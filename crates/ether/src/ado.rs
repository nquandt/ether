//! The Azure DevOps adapter, behind the same calls as GitHub. A project's
//! repository is `project/repo` in the connection's organization.

use serde_json::{Value, json};

use crate::api::Repo;
use crate::github::{CheckSummary, GhError, Pull, PullHead, ReviewComment, Reviews, User};
use crate::triggers::{HostEvent, iso_of, ms_of_iso};
use crate::types::{EventKind, ReviewState};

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

    /// New PRs of the repository and new work items of its project created
    /// since `since` (ms), at most 100 of each.
    pub async fn events_since(&self, repo: &str, since: u64) -> Res<Vec<HostEvent>> {
        let (p, _) = Self::split(repo);
        let iso = iso_of(since);
        let url = self.api(
            repo,
            &format!(
                "pullrequests?searchCriteria.status=all&searchCriteria.queryTimeRangeType=created&searchCriteria.minTime={iso}&$top=100&{V}"
            ),
        );
        let prs = self.call(reqwest::Method::GET, &url, None).await?;
        let mut out = pr_events(&self.org, repo, &prs);
        let wiql = format!(
            "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
             AND [System.CreatedDate] >= '{iso}' ORDER BY [System.CreatedDate] DESC"
        );
        let url = format!(
            "{}/{p}/_apis/wit/wiql?timePrecision=true&$top=100&{V}",
            self.org
        );
        let ids = self
            .call(reqwest::Method::POST, &url, Some(json!({"query": wiql})))
            .await?;
        let ids: Vec<String> = ids["workItems"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|w| w["id"].as_u64().map(|i| i.to_string()))
            .collect();
        if !ids.is_empty() {
            let url = format!(
                "{}/{p}/_apis/wit/workitems?ids={}&fields=System.Title,System.Description,System.CreatedDate&{V}",
                self.org,
                ids.join(",")
            );
            let items = self.call(reqwest::Method::GET, &url, None).await?;
            out.extend(work_item_events(&self.org, p, &items));
        }
        Ok(out)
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

/// Events from an Azure DevOps PR list.
pub fn pr_events(org: &str, repo: &str, v: &Value) -> Vec<HostEvent> {
    let (p, r) = repo.split_once('/').unwrap_or((repo, repo));
    let mut out = Vec::new();
    for pr in v["value"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let (Some(number), Some(created)) = (
            pr["pullRequestId"].as_u64(),
            pr["creationDate"].as_str().and_then(ms_of_iso),
        ) else {
            continue;
        };
        out.push(HostEvent {
            id: format!("ado:{repo}:pr:{number}"),
            kind: EventKind::PullRequest,
            number,
            title: pr["title"].as_str().unwrap_or_default().into(),
            body: pr["description"].as_str().unwrap_or_default().into(),
            url: format!("{org}/{p}/_git/{r}/pullrequest/{number}"),
            created,
        });
    }
    out
}

/// Events from an Azure DevOps work item list (`_apis/wit/workitems`).
pub fn work_item_events(org: &str, project: &str, v: &Value) -> Vec<HostEvent> {
    let mut out = Vec::new();
    for w in v["value"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let f = &w["fields"];
        let (Some(number), Some(created)) = (
            w["id"].as_u64(),
            f["System.CreatedDate"].as_str().and_then(ms_of_iso),
        ) else {
            continue;
        };
        out.push(HostEvent {
            id: format!("ado:{project}:workitem:{number}"),
            kind: EventKind::Issue,
            number,
            title: f["System.Title"].as_str().unwrap_or_default().into(),
            body: f["System.Description"].as_str().unwrap_or_default().into(),
            url: format!("{org}/{project}/_workitems/edit/{number}"),
            created,
        });
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prs_and_work_items_become_events() {
        let org = "https://dev.azure.com/acme";
        let prs = json!({"value": [
            {"pullRequestId": 9, "title": "Add X", "description": "d",
             "creationDate": "2100-01-01T00:00:01.1234567Z"}
        ]});
        let ev = pr_events(org, "web/app", &prs);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].id, "ado:web/app:pr:9");
        assert_eq!(ev[0].kind, EventKind::PullRequest);
        assert_eq!(ev[0].created, 4_102_444_801_123);
        assert_eq!(ev[0].url, format!("{org}/web/_git/app/pullrequest/9"));
        let items = json!({"value": [
            {"id": 31, "fields": {"System.Title": "Bug", "System.CreatedDate": "2100-01-01T00:01:00Z"}}
        ]});
        let ev = work_item_events(org, "web", &items);
        assert_eq!(ev[0].id, "ado:web:workitem:31");
        assert_eq!(ev[0].kind, EventKind::Issue);
        assert_eq!(ev[0].created, 4_102_444_860_000);
    }
}
