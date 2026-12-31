//! S3-compatible object storage (AWS S3, Cloudflare R2, Backblaze B2, MinIO)
//! over its REST API, signed with AWS Signature Version 4.
//!
//! A conditional write is a PutObject with `If-None-Match: *` or `If-Match:
//! <ETag>`. S3 checks the condition and writes in one step, so it is a
//! compare-and-swap. Requests use the path style: `<endpoint>/<bucket>/<key>`.
//!
//! An S3 ETag is a hash of the content, so two writes of the same bytes have
//! the same ETag. The lease record and the manifest never repeat their bytes
//! (the beat and the epoch only go up), so this is safe for them.

use std::collections::BTreeMap;
use std::time::Duration;

use ether_lease::{Cond, StoreError, Version};
use reqwest::{Method, StatusCode, Url};
use time::OffsetDateTime;
use tokio::time::Instant;

use crate::sign::{amz_date, enc, hmac, sha256_hex, tags};
use crate::{LONGEST, body, check_key, err, headers, http_client, http_err, limit};

#[derive(Clone)]
pub struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub region: String,
}

/// One bucket (and an optional key prefix in it) on an S3-compatible store.
#[derive(Clone)]
pub struct S3 {
    http: reqwest::Client,
    /// `scheme://host[:port]`.
    endpoint: String,
    /// `host[:port]`, as the Host header carries it.
    host: String,
    bucket: String,
    prefix: String,
    creds: S3Credentials,
    page: usize,
}

impl S3 {
    /// `endpoint` is `https://s3.<region>.amazonaws.com`,
    /// `https://<account>.r2.cloudflarestorage.com`, the B2 S3 endpoint, or a
    /// MinIO address.
    pub fn new(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        creds: S3Credentials,
    ) -> Result<Self, StoreError> {
        let url = Url::parse(endpoint).map_err(err)?;
        let host = match (url.host_str(), url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => return Err(err("s3: the endpoint has no host")),
        };
        Ok(Self {
            http: http_client(),
            endpoint: format!("{}://{host}", url.scheme()),
            host,
            bucket: bucket.to_string(),
            prefix: crate::norm_prefix(prefix),
            creds,
            page: 1000,
        })
    }

    /// Lists in pages of `n` keys (the default is the S3 maximum, 1000).
    pub fn with_page_size(mut self, n: usize) -> Self {
        self.page = n;
        self
    }

    /// Makes the bucket if it does not exist.
    pub async fn create_bucket(&self) -> Result<(), StoreError> {
        let path = format!("/{}", self.bucket);
        let (s, body) = self.send(Method::PUT, &path, &[], vec![], vec![]).await?;
        match s {
            StatusCode::OK => Ok(()),
            StatusCode::CONFLICT if body.contains("BucketAlreadyOwnedByYou") => Ok(()),
            s => Err(fail("create bucket", s, &body)),
        }
    }

    /// Whether the bucket is there: a list of at most one key.
    pub async fn bucket_exists(&self) -> Result<bool, StoreError> {
        let path = format!("/{}", self.bucket);
        let q = [("list-type", "2".to_string()), ("max-keys", "1".into())];
        let (s, body) = self.send(Method::GET, &path, &q, vec![], vec![]).await?;
        match s {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND if body.contains("NoSuchBucket") => Ok(false),
            s => Err(fail("list", s, &body)),
        }
    }

    pub async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        check_key(key)?;
        let start = Instant::now();
        let r = headers(
            start,
            self.request(Method::GET, &self.path(key), &[], vec![], vec![], LONGEST),
        )
        .await?;
        let s = r.status();
        if s == StatusCode::OK {
            let v = etag(&r)?;
            return Ok(Some((body(start, r).await?, v)));
        }
        let body = body(start, r).await.unwrap_or_default();
        let body = String::from_utf8_lossy(&body);
        match s {
            StatusCode::NOT_FOUND if body.contains("NoSuchKey") => Ok(None),
            s => Err(fail("get", s, &body)),
        }
    }

    pub async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        check_key(key)?;
        let headers = match &cond {
            Cond::IfAbsent => vec![("if-none-match", "*".to_string())],
            Cond::IfMatch(v) => vec![("if-match", v.0.clone())],
        };
        let r = self
            .request(
                Method::PUT,
                &self.path(key),
                &[],
                headers,
                data.to_vec(),
                limit(data.len() as u64),
            )
            .await?;
        let s = r.status();
        if s == StatusCode::OK {
            return etag(&r);
        }
        let body = r.text().await.unwrap_or_default();
        match s {
            StatusCode::PRECONDITION_FAILED => Err(StoreError::Conflict),
            // A conditional write that raced another write of the same key.
            StatusCode::CONFLICT => Err(StoreError::Conflict),
            // If-Match on an object that is gone.
            StatusCode::NOT_FOUND if body.contains("NoSuchKey") => Err(StoreError::Conflict),
            s => Err(fail("put", s, &body)),
        }
    }

    /// Deletes an object, if it is there.
    pub async fn delete(&self, key: &str) -> Result<(), StoreError> {
        check_key(key)?;
        let (s, body) = self
            .send(Method::DELETE, &self.path(key), &[], vec![], vec![])
            .await?;
        match s {
            StatusCode::NO_CONTENT | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND if body.contains("NoSuchKey") => Ok(()),
            // A key with no delete permission: not worth another try.
            s @ StatusCode::FORBIDDEN => Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                fail("delete", s, &body).to_string(),
            ))),
            s => Err(fail("delete", s, &body)),
        }
    }

    /// The `Date` of an answer of the service, to compare clocks. Any answer
    /// has one, so this needs no permission.
    pub async fn server_date(&self) -> Result<Option<String>, StoreError> {
        let r = self
            .http
            .get(format!("{}/{}", self.endpoint, self.bucket))
            .send()
            .await
            .map_err(http_err)?;
        Ok(r.headers()
            .get("date")
            .and_then(|v| v.to_str().ok())
            .map(String::from))
    }

    pub async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        let full = format!("{}{prefix}", self.prefix);
        let path = format!("/{}", self.bucket);
        let mut keys = Vec::new();
        let mut token = String::new();
        loop {
            let mut q = vec![
                ("list-type", "2".to_string()),
                ("max-keys", self.page.to_string()),
                ("prefix", full.clone()),
            ];
            if !token.is_empty() {
                q.push(("continuation-token", token.clone()));
            }
            let (s, body) = self.send(Method::GET, &path, &q, vec![], vec![]).await?;
            if s != StatusCode::OK {
                return Err(fail("list", s, &body));
            }
            for k in tags(&body, "Key") {
                if let Some(k) = k.strip_prefix(&self.prefix) {
                    keys.push(k.to_string());
                }
            }
            let more = tags(&body, "IsTruncated").first().map(String::as_str) == Some("true");
            token = tags(&body, "NextContinuationToken")
                .pop()
                .unwrap_or_default();
            if !more || token.is_empty() {
                break;
            }
        }
        keys.sort();
        Ok(keys)
    }

    fn path(&self, key: &str) -> String {
        format!(
            "/{}/{}",
            self.bucket,
            enc(&format!("{}{key}", self.prefix), true)
        )
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    ) -> Result<(StatusCode, String), StoreError> {
        let limit = limit(body.len() as u64);
        let r = self
            .request(method, path, query, headers, body, limit)
            .await?;
        let s = r.status();
        Ok((s, r.text().await.map_err(http_err)?))
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
        limit: Duration,
    ) -> Result<reqwest::Response, StoreError> {
        let now = OffsetDateTime::now_utc();
        let date = amz_date(now);
        let day = &date[..8];
        let payload = sha256_hex(&body);
        let mut q: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (enc(k, false), enc(v, false)))
            .collect();
        q.sort();
        let qs = q
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let mut signed: BTreeMap<&str, String> = headers.into_iter().collect();
        signed.insert("host", self.host.clone());
        signed.insert("x-amz-content-sha256", payload.clone());
        signed.insert("x-amz-date", date.clone());
        let names = signed.keys().copied().collect::<Vec<_>>().join(";");
        let canon_headers: String = signed.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
        let canonical = format!("{method}\n{path}\n{qs}\n{canon_headers}\n{names}\n{payload}");
        let scope = format!("{day}/{}/s3/aws4_request", self.creds.region);
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
            sha256_hex(canonical.as_bytes())
        );
        let key = signing_key(&self.creds.secret_access_key, day, &self.creds.region);
        let sig = data_encoding::HEXLOWER.encode(&hmac(&key, to_sign.as_bytes()));
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={sig}",
            self.creds.access_key_id
        );
        let mut url = format!("{}{path}", self.endpoint);
        if !qs.is_empty() {
            url.push('?');
            url.push_str(&qs);
        }
        let mut req = self.http.request(method.clone(), &url).timeout(limit);
        if method == Method::PUT {
            req = req.header("content-length", body.len());
        }
        if signed.contains_key("if-match") || signed.contains_key("if-none-match") {
            // A conditional write goes on a connection of its own. MinIO
            // ends the connection after a 412 without a `Connection: close`
            // in the answer, so a request that reused it next failed with a
            // reset. Not signed: it is a hop-by-hop header.
            req = req.header(reqwest::header::CONNECTION, "close");
        }
        for (k, v) in signed {
            // reqwest sets Host from the URL.
            if k != "host" {
                req = req.header(k, v);
            }
        }
        req.header("authorization", auth)
            .body(body)
            .send()
            .await
            .map_err(http_err)
    }
}

pub(crate) fn signing_key(secret: &str, day: &str, region: &str) -> Vec<u8> {
    let k = hmac(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, b"s3");
    hmac(&k, b"aws4_request")
}

fn etag(r: &reqwest::Response) -> Result<Version, StoreError> {
    r.headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|v| Version(v.to_string()))
        .ok_or_else(|| err("s3: no ETag in the answer"))
}

fn fail(what: &str, s: StatusCode, body: &str) -> StoreError {
    let code = tags(body, "Code").pop().unwrap_or_default();
    err(format!("s3 {what}: {s} {code}"))
}
