//! The Azure DevOps adapter, behind the same calls as GitHub. A project's
//! repository is `project/repo` in the connection's organization.

use serde_json::{Value, json};

use crate::api::Repo;
use crate::github::{CheckSummary, GhError, Pull, PullHead, ReviewComment, Reviews, User};
use crate::types::ReviewState;

pub struct Ado {
    org: String,
    token: String,
    http: reqwest::Client,
}

type Res<T> = Result<T, GhError>;

const V: &str = "api-version=7.1";

impl Ado {
    /// `org` is the organization URL, for example `https://dev.azure.com/acme`.
    pub fn new(org: &str, token: &str) -> Self {
        Ado {
            org: org.trim_end_matches('/').into(),
            token: token.into(),
            http: reqwest::Client::builder()
                .user_agent("ether-node")
                .build()
                .expect("the HTTP client builds"),
        }
    }

    async fn call(&self, method: reqwest::Method, url: &str, body: Option<Value>) -> Res<Value> {
        let mut req = self
            .http
            .request(method, url)
            .basic_auth("", Some(&self.token));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| GhError(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| GhError(e.to_string()))?;
        if !status.is_success() {
            return Err(GhError(format!(
                "{status}: {}",
                &text[..text.len().min(300)]
            )));
        }
        serde_json::from_str(&text).map_err(|e| GhError(format!("not JSON (check the token): {e}")))
    }

    fn split(repo: &str) -> (&str, &str) {
        repo.split_once('/').unwrap_or((repo, repo))
    }

    pub async fn login(&self) -> Res<String> {
        let v = self
            .call(
                reqwest::Method::GET,
                &format!("{}/_apis/connectionData", self.org),
                None,
            )
            .await?;
        Ok(v["authenticatedUser"]["providerDisplayName"]
            .as_str()
            .unwrap_or("azure-devops")
            .into())
    }

    pub async fn repos(&self) -> Res<Vec<Repo>> {
        let v = self
            .call(
                reqwest::Method::GET,
                &format!("{}/_apis/git/repositories?{V}", self.org),
                None,
            )
            .await?;
        Ok(v["value"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| Repo {
                full_name: format!(
                    "{}/{}",
                    r["project"]["name"].as_str().unwrap_or_default(),
                    r["name"].as_str().unwrap_or_default()
                ),
                default_branch: r["defaultBranch"]
                    .as_str()
                    .unwrap_or("refs/heads/main")
                    .trim_start_matches("refs/heads/")
                    .into(),
                private: true,
            })
            .collect())
    }

    fn api(&self, repo: &str, rest: &str) -> String {
        let (p, r) = Self::split(repo);
        format!("{}/{p}/_apis/git/repositories/{r}/{rest}", self.org)
    }

    fn to_pull(&self, repo: &str, v: &Value) -> Pull {
        let (p, r) = Self::split(repo);
        let number = v["pullRequestId"].as_u64().unwrap_or(0);
        let status = v["status"].as_str().unwrap_or("active");
        Pull {
            number,
            html_url: format!("{}/{p}/_git/{r}/pullrequest/{number}", self.org),
            title: v["title"].as_str().unwrap_or_default().into(),
            state: if status == "active" {
                "open".into()
            } else {
                "closed".into()
            },
            merged_at: (status == "completed").then(|| "merged".into()),
            head: PullHead {
                sha: v["lastMergeSourceCommit"]["commitId"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                branch: v["sourceRefName"]
                    .as_str()
                    .unwrap_or_default()
                    .trim_start_matches("refs/heads/")
                    .into(),
            },
        }
    }

    pub async fn pull_for(&self, repo: &str, branch: &str) -> Res<Option<Pull>> {
        let url = self.api(
            repo,
            &format!("pullrequests?searchCriteria.sourceRefName=refs/heads/{branch}&searchCriteria.status=all&{V}"),
        );
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(v["value"]
            .as_array()
            .and_then(|a| a.first())
            .map(|p| self.to_pull(repo, p)))
    }

    pub async fn pull(&self, repo: &str, number: u64) -> Res<Pull> {
        let url = self.api(repo, &format!("pullrequests/{number}?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(self.to_pull(repo, &v))
    }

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
        let url = self.api(repo, &format!("pullrequests?{V}"));
        let v = self
            .call(
                reqwest::Method::POST,
                &url,
                Some(json!({
                    "sourceRefName": format!("refs/heads/{branch}"),
                    "targetRefName": format!("refs/heads/{base}"),
                    "title": title,
                    "description": body,
                })),
            )
            .await?;
        Ok(self.to_pull(repo, &v))
    }

    /// The PR statuses (build policies post here).
    pub async fn checks(&self, repo: &str, number: u64) -> Res<CheckSummary> {
        let url = self.api(repo, &format!("pullrequests/{number}/statuses?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let mut s = CheckSummary {
            pending: 0,
            failed: Vec::new(),
            passed: 0,
            details: String::new(),
        };
        for st in v["value"].as_array().cloned().unwrap_or_default() {
            let name = st["context"]["name"]
                .as_str()
                .unwrap_or("check")
                .to_string();
            match st["state"].as_str() {
                Some("succeeded") | Some("notApplicable") => s.passed += 1,
                Some("failed") | Some("error") => {
                    s.details.push_str(&format!(
                        "## {name}\n{}\n{}\n",
                        st["targetUrl"].as_str().unwrap_or_default(),
                        st["description"].as_str().unwrap_or_default()
                    ));
                    s.failed.push(name);
                }
                _ => s.pending += 1,
            }
        }
        Ok(s)
    }

    /// The comments of the PR threads, and the review decision from the
    /// reviewer votes.
    pub async fn reviews(&self, repo: &str, number: u64) -> Res<Reviews> {
        let url = self.api(repo, &format!("pullrequests/{number}/threads?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let mut out = Vec::new();
        for t in v["value"].as_array().cloned().unwrap_or_default() {
            let path = t["threadContext"]["filePath"].as_str().map(String::from);
            for c in t["comments"].as_array().cloned().unwrap_or_default() {
                if c["commentType"].as_str() == Some("system") {
                    continue;
                }
                out.push(ReviewComment {
                    id: t["id"].as_u64().unwrap_or(0) * 1000 + c["id"].as_u64().unwrap_or(0),
                    body: c["content"].as_str().unwrap_or_default().into(),
                    path: path.clone(),
                    line: t["threadContext"]["rightFileStart"]["line"].as_u64(),
                    user: User {
                        login: c["author"]["displayName"]
                            .as_str()
                            .unwrap_or("reviewer")
                            .into(),
                        kind: String::new(),
                    },
                });
            }
        }
        out.sort_by_key(|c| c.id);
        let url = self.api(repo, &format!("pullrequests/{number}/reviewers?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let votes: Vec<i64> = v["value"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|r| r["vote"].as_i64())
            .collect();
        Ok(Reviews {
            comments: out,
            state: vote_state(&votes),
        })
    }

    /// The clone URL and the header with the token.
    pub fn git_auth(&self, repo: &str, token: &str) -> (String, String) {
        let (p, r) = Self::split(repo);
        let basic = data_encoding::BASE64.encode(format!(":{token}").as_bytes());
        (
            format!("{}/{p}/_git/{r}", self.org),
            format!("http.extraHeader=Authorization: Basic {basic}"),
        )
    }
}

/// The review decision from Azure DevOps votes: 10 approved, 5 approved with
/// suggestions, 0 no vote, -5 waiting for the author, -10 rejected.
fn vote_state(votes: &[i64]) -> ReviewState {
    if votes.iter().any(|v| *v < 0) {
        ReviewState::ChangesRequested
    } else if votes.iter().any(|v| *v > 0) {
        ReviewState::Approved
    } else {
        ReviewState::None
    }
}
