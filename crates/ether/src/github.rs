//! The GitHub adapter: the REST calls that the API and the runner need.
//! Every write first checks what exists, so a replayed step does not make a
//! second PR.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::Repo;

pub struct Github {
    token: String,
    http: reqwest::Client,
    base: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct GhError(pub String);

type Res<T> = Result<T, GhError>;

#[derive(Debug, Clone, Deserialize)]
pub struct Pull {
    pub number: u64,
    pub html_url: String,
    pub title: String,
    pub state: String,
    #[serde(default)]
    pub merged_at: Option<String>,
    pub head: PullHead,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullHead {
    pub sha: String,
    #[serde(rename = "ref")]
    pub branch: String,
}

#[derive(Debug, Clone)]
pub struct CheckSummary {
    pub pending: usize,
    pub failed: Vec<String>,
    pub passed: usize,
    /// Details of the failed checks: names and output summaries.
    pub details: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewComment {
    pub id: u64,
    pub body: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u64>,
    pub user: User,
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub login: String,
    #[serde(rename = "type", default)]
    pub kind: String,
}

impl Github {
    pub fn new(token: &str) -> Self {
        let base =
            std::env::var("ETHER_GITHUB_API").unwrap_or_else(|_| "https://api.github.com".into());
        Github {
            token: token.into(),
            http: reqwest::Client::builder()
                .user_agent("ether-node")
                .build()
                .expect("the HTTP client builds"),
            base,
        }
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Res<Value> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28");
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| GhError(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| GhError(e.to_string()))?;
        if !status.is_success() {
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["message"].as_str().map(String::from))
                .unwrap_or(text);
            return Err(GhError(format!("{status}: {msg}")));
        }
        if text.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| GhError(e.to_string()))
    }

    async fn get(&self, path: &str) -> Res<Value> {
        self.call(reqwest::Method::GET, path, None).await
    }

    pub async fn login(&self) -> Res<String> {
        let v = self.get("/user").await?;
        v["login"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| GhError("no login in the answer".into()))
    }

    /// The name and e-mail for commits as this user.
    pub async fn identity(&self) -> Res<(String, String)> {
        let v = self.get("/user").await?;
        let login = v["login"].as_str().unwrap_or("ether").to_string();
        let id = v["id"].as_u64().unwrap_or(0);
        let name = v["name"].as_str().unwrap_or(&login).to_string();
        Ok((name, format!("{id}+{login}@users.noreply.github.com")))
    }

    pub async fn repos(&self) -> Res<Vec<Repo>> {
        let v = self
            .get("/user/repos?per_page=100&sort=pushed&affiliation=owner,collaborator,organization_member")
            .await?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| Repo {
                full_name: r["full_name"].as_str().unwrap_or_default().into(),
                default_branch: r["default_branch"].as_str().unwrap_or("main").into(),
                private: r["private"].as_bool().unwrap_or(false),
            })
            .collect())
    }

    pub async fn default_branch(&self, repo: &str) -> Res<String> {
        let v = self.get(&format!("/repos/{repo}")).await?;
        Ok(v["default_branch"].as_str().unwrap_or("main").into())
    }

    /// The PR of a branch, open or not.
    pub async fn pull_for(&self, repo: &str, branch: &str) -> Res<Option<Pull>> {
        let owner = repo.split('/').next().unwrap_or_default();
        let v = self
            .get(&format!(
                "/repos/{repo}/pulls?state=all&head={owner}:{branch}"
            ))
            .await?;
        let list: Vec<Pull> = serde_json::from_value(v).map_err(|e| GhError(e.to_string()))?;
        Ok(list.into_iter().next())
    }

    pub async fn pull(&self, repo: &str, number: u64) -> Res<Pull> {
        let v = self.get(&format!("/repos/{repo}/pulls/{number}")).await?;
        serde_json::from_value(v).map_err(|e| GhError(e.to_string()))
    }

    /// Opens a PR for the branch, or returns the one that exists.
    pub async fn open_pull(
        &self,
        repo: &str,
        branch: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Res<Pull> {
        if let Some(p) = self.pull_for(repo, branch).await? {
            return Ok(p);
        }
        let v = self
            .call(
                reqwest::Method::POST,
                &format!("/repos/{repo}/pulls"),
                Some(json!({"title": title, "head": branch, "base": base, "body": body})),
            )
            .await?;
        serde_json::from_value(v).map_err(|e| GhError(e.to_string()))
    }

    /// The check runs of a commit.
    pub async fn checks(&self, repo: &str, sha: &str) -> Res<CheckSummary> {
        let v = self
            .get(&format!(
                "/repos/{repo}/commits/{sha}/check-runs?per_page=100"
            ))
            .await?;
        let mut s = CheckSummary {
            pending: 0,
            failed: Vec::new(),
            passed: 0,
            details: String::new(),
        };
        for c in v["check_runs"].as_array().cloned().unwrap_or_default() {
            let name = c["name"].as_str().unwrap_or("check").to_string();
            match (c["status"].as_str(), c["conclusion"].as_str()) {
                (Some("completed"), Some("success" | "neutral" | "skipped")) => s.passed += 1,
                (Some("completed"), _) => {
                    let summary = c["output"]["summary"].as_str().unwrap_or_default();
                    let text = c["output"]["text"].as_str().unwrap_or_default();
                    s.details.push_str(&format!(
                        "## {name}\n{}\n{}\n{}\n",
                        c["html_url"].as_str().unwrap_or_default(),
                        summary,
                        &text[..text.len().min(4000)]
                    ));
                    s.failed.push(name);
                }
                _ => s.pending += 1,
            }
        }
        Ok(s)
    }

    /// Review comments and reviews with a body, newer than `after_id`.
    pub async fn review_comments(&self, repo: &str, number: u64) -> Res<Vec<ReviewComment>> {
        let v = self
            .get(&format!(
                "/repos/{repo}/pulls/{number}/comments?per_page=100"
            ))
            .await?;
        let mut out: Vec<ReviewComment> =
            serde_json::from_value(v).map_err(|e| GhError(e.to_string()))?;
        let reviews = self
            .get(&format!(
                "/repos/{repo}/pulls/{number}/reviews?per_page=100"
            ))
            .await?;
        for r in reviews.as_array().cloned().unwrap_or_default() {
            let body = r["body"].as_str().unwrap_or_default();
            if body.trim().is_empty() {
                continue;
            }
            out.push(ReviewComment {
                id: r["id"].as_u64().unwrap_or(0),
                body: body.into(),
                path: None,
                line: None,
                user: serde_json::from_value(r["user"].clone()).unwrap_or(User {
                    login: "reviewer".into(),
                    kind: String::new(),
                }),
            });
        }
        let issue = self
            .get(&format!(
                "/repos/{repo}/issues/{number}/comments?per_page=100"
            ))
            .await?;
        for r in issue.as_array().cloned().unwrap_or_default() {
            out.push(ReviewComment {
                id: r["id"].as_u64().unwrap_or(0),
                body: r["body"].as_str().unwrap_or_default().into(),
                path: None,
                line: None,
                user: serde_json::from_value(r["user"].clone()).unwrap_or(User {
                    login: "reviewer".into(),
                    kind: String::new(),
                }),
            });
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }
}

/// The HTTPS clone URL and the extra header that carries the token, so the
/// token is never written to `.git/config`.
pub fn git_auth(repo: &str, token: &str) -> (String, String) {
    let base = std::env::var("ETHER_GITHUB_GIT").unwrap_or_else(|_| "https://github.com".into());
    let basic = data_encoding::BASE64.encode(format!("x-access-token:{token}").as_bytes());
    (
        format!("{base}/{repo}.git"),
        format!("http.extraHeader=Authorization: Basic {basic}"),
    )
}
