//! Azure Blob Storage over its REST API.
//!
//! A conditional write is a Put Blob with `If-None-Match: *` or `If-Match:
//! <ETag>`. Azure checks the condition and writes in one step, so it is a
//! compare-and-swap; the referee needs no blob lease.
//!
//! Auth: a Microsoft Entra token (a managed identity or workload identity
//! federation, no secret on the node; see [`crate::entra`]), a SAS token
//! (scope it to one container with read, create, write and list), or the
//! account key (Shared Key), which Azurite also takes.

use std::sync::Arc;

use ether_lease::{Cond, StoreError, Version};
use reqwest::{Method, StatusCode, Url};
use time::OffsetDateTime;
use tokio::time::Instant;

use crate::sign::{enc, hmac, rfc1123, tags};
use crate::token::CachedToken;
use crate::{LONGEST, body, check_key, err, headers, http_client, http_err, limit};

const API_VERSION: &str = "2021-12-02";

#[derive(Clone)]
pub enum AzureAuth {
    /// A SAS token: the query string of a SAS URL, without the `?`.
    Sas(String),
    /// The storage account name and its key (Shared Key).
    SharedKey { account: String, key: Vec<u8> },
    /// A Microsoft Entra token, sent as `Authorization: Bearer`.
    Bearer(Arc<CachedToken>),
}

/// One container (and an optional key prefix in it) on Azure Blob.
#[derive(Clone)]
pub struct AzureBlob {
    http: reqwest::Client,
    /// `scheme://host[:port]/[account/]container`, without a trailing `/`.
    container_url: String,
    prefix: String,
    auth: AzureAuth,
    page: usize,
}

impl AzureBlob {
    /// `container_url` is `https://<account>.blob.core.windows.net/<container>`
    /// (or the Azurite form `http://127.0.0.1:10000/<account>/<container>`).
    /// `prefix` goes in front of every key.
    pub fn new(container_url: &str, prefix: &str, auth: AzureAuth) -> Self {
        Self {
            http: http_client(),
            container_url: container_url.trim_end_matches('/').to_string(),
            prefix: crate::norm_prefix(prefix),
            auth,
            page: 5000,
        }
    }

    /// Lists in pages of `n` keys (the default is the Azure maximum, 5000).
    pub fn with_page_size(mut self, n: usize) -> Self {
        self.page = n;
        self
    }

    /// Makes the container if it does not exist. Needs the account key, or a
    /// SAS for the account.
    pub async fn create_container(&self) -> Result<(), StoreError> {
        let r = self
            .send(
                Method::PUT,
                None,
                &[("restype", "container".into())],
                vec![],
                vec![],
            )
            .await?;
        match r.status() {
            StatusCode::CREATED | StatusCode::CONFLICT => Ok(()),
            s => Err(fail("create container", s, &r)),
        }
    }

    /// Whether the container is there: a list of at most one key, which a
    /// SAS for the container may do (it may not make the container).
    pub async fn container_exists(&self) -> Result<bool, StoreError> {
        let q = [
            ("comp", "list".to_string()),
            ("maxresults", "1".into()),
            ("restype", "container".into()),
        ];
        let r = self.send(Method::GET, None, &q, vec![], vec![]).await?;
        match r.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND if code(&r) == "ContainerNotFound" => Ok(false),
            s => Err(fail("list", s, &r)),
        }
    }

    pub async fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Version)>, StoreError> {
        check_key(key)?;
        let start = Instant::now();
        let r = headers(
            start,
            self.send(Method::GET, Some(key), &[], vec![], vec![]),
        )
        .await?;
        match r.status() {
            StatusCode::OK => {
                let v = etag(&r)?;
                Ok(Some((body(start, r).await?, v)))
            }
            StatusCode::NOT_FOUND if code(&r) == "BlobNotFound" => Ok(None),
            s => Err(fail("get", s, &r)),
        }
    }

    pub async fn put(&self, key: &str, data: &[u8], cond: Cond) -> Result<Version, StoreError> {
        check_key(key)?;
        let mut headers = vec![("x-ms-blob-type", "BlockBlob".to_string())];
        match &cond {
            Cond::IfAbsent => headers.push(("if-none-match", "*".into())),
            Cond::IfMatch(v) => headers.push(("if-match", v.0.clone())),
        }
        let r = self
            .send(Method::PUT, Some(key), &[], headers, data.to_vec())
            .await?;
        let c = code(&r);
        match r.status() {
            StatusCode::CREATED => etag(&r),
            StatusCode::PRECONDITION_FAILED => Err(StoreError::Conflict),
            StatusCode::CONFLICT if c == "BlobAlreadyExists" => Err(StoreError::Conflict),
            // If-Match on a blob that is gone.
            StatusCode::NOT_FOUND if c == "BlobNotFound" => Err(StoreError::Conflict),
            s => Err(fail("put", s, &r)),
        }
    }

    /// Deletes a blob, if it is there. Needs the delete permission (`d`) in a
    /// SAS.
    pub async fn delete(&self, key: &str) -> Result<(), StoreError> {
        check_key(key)?;
        let r = self
            .send(Method::DELETE, Some(key), &[], vec![], vec![])
            .await?;
        match r.status() {
            StatusCode::ACCEPTED | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND if code(&r) == "BlobNotFound" => Ok(()),
            // A SAS with no delete permission: not worth another try.
            s @ StatusCode::FORBIDDEN => Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                fail("delete", s, &r).to_string(),
            ))),
            s => Err(fail("delete", s, &r)),
        }
    }

    /// The `Date` of an answer of the service, to compare clocks. Any answer
    /// has one, so this needs no permission.
    pub async fn server_date(&self) -> Result<Option<String>, StoreError> {
        let r = self
            .http
            .get(format!("{}?restype=container", self.container_url))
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
        let mut keys = Vec::new();
        let mut marker = String::new();
        loop {
            let mut q = vec![
                ("comp", "list".to_string()),
                ("maxresults", self.page.to_string()),
                ("prefix", full.clone()),
                ("restype", "container".into()),
            ];
            if !marker.is_empty() {
                q.push(("marker", marker.clone()));
            }
            let r = self.send(Method::GET, None, &q, vec![], vec![]).await?;
            if r.status() != StatusCode::OK {
                return Err(fail("list", r.status(), &r));
            }
            let body = r.text().await.map_err(http_err)?;
            for name in tags(&body, "Name") {
                if let Some(k) = name.strip_prefix(&self.prefix) {
                    keys.push(k.to_string());
                }
            }
            marker = tags(&body, "NextMarker").pop().unwrap_or_default();
            if marker.is_empty() {
                break;
            }
        }
        keys.sort();
        Ok(keys)
    }

    async fn send(
        &self,
        method: Method,
        key: Option<&str>,
        query: &[(&str, String)],
        mut headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    ) -> Result<reqwest::Response, StoreError> {
        let mut url = self.container_url.clone();
        if let Some(k) = key {
            url.push('/');
            url.push_str(&enc(&format!("{}{k}", self.prefix), true));
        }
        let mut qs: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{k}={}", enc(v, false)))
            .collect();
        if let AzureAuth::Sas(sas) = &self.auth {
            qs.push(sas.clone());
        }
        if !qs.is_empty() {
            url.push('?');
            url.push_str(&qs.join("&"));
        }
        headers.push(("x-ms-date", rfc1123(OffsetDateTime::now_utc())));
        headers.push(("x-ms-version", API_VERSION.into()));
        match &self.auth {
            AzureAuth::SharedKey { account, key } => {
                let path = Url::parse(&url).map_err(err)?.path().to_string();
                let sig = shared_key(&method, &path, query, &headers, body.len(), account, key);
                headers.push(("authorization", format!("SharedKey {account}:{sig}")));
            }
            AzureAuth::Bearer(t) => {
                let token = t.get().await.map_err(err)?;
                headers.push(("authorization", format!("Bearer {token}")));
            }
            AzureAuth::Sas(_) => {}
        }
        // Only `get` asks for an object; it sets its own limits.
        let limit = if method == Method::GET && key.is_some() {
            LONGEST
        } else {
            limit(body.len() as u64)
        };
        let mut req = self.http.request(method.clone(), &url).timeout(limit);
        if method == Method::PUT {
            // Azure wants the length even for an empty body.
            req = req.header("content-length", body.len());
        }
        for (k, v) in headers {
            req = req.header(k, v);
        }
        req.body(body).send().await.map_err(http_err)
    }
}

/// The Shared Key signature of one request (the 2009-09-19 and later form).
fn shared_key(
    method: &Method,
    path: &str,
    query: &[(&str, String)],
    headers: &[(&str, String)],
    len: usize,
    account: &str,
    key: &[u8],
) -> String {
    let h = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    let len = if len == 0 {
        String::new()
    } else {
        len.to_string()
    };
    let mut ms: Vec<_> = headers
        .iter()
        .filter(|(k, _)| k.starts_with("x-ms-"))
        .collect();
    ms.sort();
    let mut canon = String::new();
    for (k, v) in ms {
        canon.push_str(&format!("{k}:{v}\n"));
    }
    let mut resource = format!("/{account}{path}");
    let mut q: Vec<_> = query.iter().collect();
    q.sort();
    for (k, v) in q {
        resource.push_str(&format!("\n{k}:{v}"));
    }
    let to_sign = format!(
        "{method}\n\n\n{len}\n\n\n\n\n{}\n{}\n\n\n{canon}{resource}",
        h("if-match"),
        h("if-none-match"),
    );
    data_encoding::BASE64.encode(&hmac(key, to_sign.as_bytes()))
}

fn code(r: &reqwest::Response) -> String {
    r.headers()
        .get("x-ms-error-code")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

fn etag(r: &reqwest::Response) -> Result<Version, StoreError> {
    r.headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|v| Version(v.to_string()))
        .ok_or_else(|| err("azure: no ETag in the answer"))
}

fn fail(what: &str, s: StatusCode, r: &reqwest::Response) -> StoreError {
    err(format!("azure {what}: {s} {}", code(r)))
}
