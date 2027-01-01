//! The GitHub adapter: the REST calls that the API and the runner need.
//! Every write first checks what exists, so a replayed step does not make a
//! second PR.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::events::HostEvent;
use crate::events::{Author, Decision, Vote};
use crate::hosts::GitHosts;
use crate::hosts::Repo;
use ether_data::types::{EventKind, GitOwner};
use ether_data::util::clip;
use ether_data::util::{iso_of, ms_of_iso};

pub struct Github {
    token: String,
    http: reqwest::Client,
    base: String,
    git: String,
    /// The account that the token acts as, if the caller knows it.
    me: Option<String>,
    /// Hears whether the host takes the token.
    ear: Option<crate::hosts::Ear>,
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
    #[serde(default)]
    pub base: PullBase,
    #[serde(default)]
    pub body: Option<String>,
}

/// The repository that a PR goes to.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PullBase {
    #[serde(default)]
    pub repo: Option<PullRepo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRepo {
    #[serde(default)]
    pub private: Option<bool>,
}

impl Pull {
    /// Whether its repository is private; none: the host does not say.
    pub fn private(&self) -> Option<bool> {
        self.base.repo.as_ref().and_then(|r| r.private)
    }
}

/// A comment on an issue, a PR or a work item.
#[derive(Debug, Clone)]
pub struct Comment {
    pub id: u64,
    pub body: String,
    pub author: Author,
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

impl CheckSummary {
    /// The number of checks in each state; none when there is no check.
    pub fn counts(&self) -> Option<ether_data::types::CheckCounts> {
        let (passed, failed, running) = (
            self.passed as u64,
            self.failed.len() as u64,
            self.pending as u64,
        );
        let total = passed + failed + running;
        (total > 0).then_some(ether_data::types::CheckCounts {
            passed,
            failed,
            running,
            total,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ReviewComment {
    pub id: u64,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    /// The author's name as people see it. It proves nothing.
    pub name: String,
    pub author: Author,
}

/// What the PR loop reads about the reviews of a PR, from anybody.
#[derive(Debug, Clone)]
pub struct Reviews {
    pub comments: Vec<ReviewComment>,
    pub decisions: Vec<Decision>,
}

fn repo_of(r: &Value) -> Repo {
    Repo {
        full_name: r["full_name"].as_str().unwrap_or_default().into(),
        default_branch: r["default_branch"].as_str().unwrap_or("main").into(),
        private: r["private"].as_bool().unwrap_or(false),
    }
}

/// The owner of an installation of an app.
fn installed(i: &Value) -> Option<GitOwner> {
    Some(GitOwner {
        name: i["account"]["login"].as_str()?.into(),
        installation: Some(i["id"].as_u64()?),
    })
}

impl Github {
    pub fn new(hosts: &GitHosts, token: &str) -> Self {
        let mut g = Self::with_base(token, &hosts.github_api());
        g.git = hosts.github_git();
        g
    }

    /// A client for the API at `base` (for example a fake in a test).
    pub fn with_base(token: &str, base: &str) -> Self {
        let base = base.trim_end_matches('/').to_string();
        Github {
            token: token.into(),
            http: reqwest::Client::builder()
                .user_agent("ether-node")
                .build()
                .expect("the HTTP client builds"),
            base,
            git: GitHosts::default().github_git(),
            me: None,
            ear: None,
        }
    }

    /// Tells `ear` whether the host takes the token.
    pub fn heard_by(mut self, ear: crate::hosts::Ear) -> Self {
        self.ear = Some(ear);
        self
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
        if let Some(ear) = &self.ear {
            ear(status.as_u16());
        }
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

    /// The token acts as `login` (an installation token cannot ask).
    pub fn acting_as(mut self, login: &str) -> Self {
        self.me = Some(login.into());
        self
    }

    /// The account that the token acts as.
    pub async fn me(&self) -> Res<String> {
        match &self.me {
            Some(l) => Ok(l.clone()),
            None => self.login().await,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Every entry of a list, page by page (at most 2,000): a stranger with
    /// a hundred comments must not hide the ones after them.
    async fn list(&self, path: &str) -> Res<Vec<Value>> {
        self.list_in(path, None).await
    }

    /// [`Github::list`], with the list in the field `field` of the answer.
    async fn list_in(&self, path: &str, field: Option<&str>) -> Res<Vec<Value>> {
        let and = if path.contains('?') { '&' } else { '?' };
        let mut out = Vec::new();
        for page in 1..=20 {
            let v = self
                .get(&format!("{path}{and}per_page=100&page={page}"))
                .await?;
            let v = field.map_or(&v, |f| &v[f]);
            let list = v.as_array().cloned().unwrap_or_default();
            let n = list.len();
            out.extend(list);
            if n < 100 {
                break;
            }
        }
        Ok(out)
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

    /// The repositories that the user of the token can reach (at most 2,000).
    pub async fn repos(&self) -> Res<Vec<Repo>> {
        let list = self
            .list("/user/repos?sort=pushed&affiliation=owner,collaborator,organization_member")
            .await?;
        Ok(list.iter().map(repo_of).collect())
    }

    /// The token can see the repository. A host that hides a private one
    /// answers 404 (or 403).
    pub async fn sees(&self, repo: &str) -> Res<bool> {
        match self.get(&format!("/repos/{repo}")).await {
            Ok(_) => Ok(true),
            Err(GhError(e))
                if e.starts_with("404")
                    || e.starts_with("403") && !e.to_lowercase().contains("rate limit") =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    pub async fn default_branch(&self, repo: &str) -> Res<String> {
        let v = self.get(&format!("/repos/{repo}")).await?;
        Ok(v["default_branch"].as_str().unwrap_or("main").into())
    }

    /// The protected branches of a repository (the first 100), for the Git
    /// route's push policy.
    pub async fn protected_branches(&self, repo: &str) -> Res<Vec<String>> {
        let v = self
            .get(&format!(
                "/repos/{repo}/branches?protected=true&per_page=100"
            ))
            .await?;
        Ok(v.as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|b| b["name"].as_str().map(String::from))
            .collect())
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

    /// Every PR of a branch, open or not, newest first.
    pub async fn pulls_for(&self, repo: &str, branch: &str) -> Res<Vec<Pull>> {
        let owner = repo.split('/').next().unwrap_or_default();
        let v = self
            .get(&format!(
                "/repos/{repo}/pulls?state=all&head={owner}:{branch}&per_page=100"
            ))
            .await?;
        serde_json::from_value(v).map_err(|e| GhError(e.to_string()))
    }

    /// Opens a PR (no lookup first: see `ether::outbox`).
    pub async fn create_pull(
        &self,
        repo: &str,
        branch: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Res<Pull> {
        let v = self
            .call(
                reqwest::Method::POST,
                &format!("/repos/{repo}/pulls"),
                Some(json!({"title": title, "head": branch, "base": base, "body": body})),
            )
            .await?;
        serde_json::from_value(v).map_err(|e| GhError(e.to_string()))
    }

    /// The comments of an issue or a PR (its conversation), oldest first.
    pub async fn comments(&self, repo: &str, number: u64) -> Res<Vec<Comment>> {
        let list = self
            .list(&format!("/repos/{repo}/issues/{number}/comments"))
            .await?;
        Ok(list
            .iter()
            .map(|c| Comment {
                id: c["id"].as_u64().unwrap_or(0),
                body: c["body"].as_str().unwrap_or_default().into(),
                author: Author::github(&c["user"]),
            })
            .collect())
    }

    /// Adds a comment to an issue or a PR.
    pub async fn comment(&self, repo: &str, number: u64, body: &str) -> Res<Comment> {
        let v = self
            .call(
                reqwest::Method::POST,
                &format!("/repos/{repo}/issues/{number}/comments"),
                Some(json!({"body": body})),
            )
            .await?;
        Ok(Comment {
            id: v["id"].as_u64().unwrap_or(0),
            body: v["body"].as_str().unwrap_or(body).into(),
            author: Author::github(&v["user"]),
        })
    }

    /// The branch is on the host.
    pub async fn branch_exists(&self, repo: &str, branch: &str) -> Res<bool> {
        match self.get(&format!("/repos/{repo}/branches/{branch}")).await {
            Ok(_) => Ok(true),
            Err(GhError(e)) if e.starts_with("404") => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn pull(&self, repo: &str, number: u64) -> Res<Pull> {
        let v = self.get(&format!("/repos/{repo}/pulls/{number}")).await?;
        serde_json::from_value(v).map_err(|e| GhError(e.to_string()))
    }

    /// Changes only the PR fields that Ether still owns.
    pub async fn update_pull(
        &self,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Res<Pull> {
        let mut patch = serde_json::Map::new();
        if let Some(title) = title {
            patch.insert("title".into(), json!(title));
        }
        if let Some(body) = body {
            patch.insert("body".into(), json!(body));
        }
        let v = self
            .call(
                reqwest::Method::PATCH,
                &format!("/repos/{repo}/pulls/{number}"),
                Some(Value::Object(patch)),
            )
            .await?;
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
                        clip(text, 4000)
                    ));
                    s.failed.push(name);
                }
                _ => s.pending += 1,
            }
        }
        Ok(s)
    }

    /// Review comments, reviews with a body and PR comments, by ID; and the
    /// decisions of the reviewers. Anybody can write them on a public
    /// repository: `ether_identity::authors::judge` keeps the trusted ones.
    pub async fn reviews(&self, repo: &str, number: u64) -> Res<Reviews> {
        let lines = self
            .list(&format!("/repos/{repo}/pulls/{number}/comments"))
            .await?;
        let reviews = self
            .list(&format!("/repos/{repo}/pulls/{number}/reviews"))
            .await?;
        let talk = self
            .list(&format!("/repos/{repo}/issues/{number}/comments"))
            .await?;
        let decisions = decisions(&reviews);
        let mut comments: Vec<ReviewComment> = lines
            .iter()
            .chain(&reviews)
            .chain(&talk)
            .map(|c| {
                let author = Author::github(&c["user"]);
                ReviewComment {
                    id: c["id"].as_u64().unwrap_or(0),
                    body: c["body"].as_str().unwrap_or_default().into(),
                    path: c["path"].as_str().map(String::from),
                    line: c["line"].as_u64(),
                    name: author.login.clone(),
                    author,
                }
            })
            .filter(|c| !c.body.trim().is_empty())
            .collect();
        comments.sort_by_key(|c| c.id);
        Ok(Reviews {
            comments,
            decisions,
        })
    }

    /// Whether the account can write to the repository. `admin` and `write`
    /// can; GitHub gives `write` for the maintain role and `read` for triage,
    /// and `read` for everybody on a public repository. A name that is no
    /// account cannot. Needs the Metadata permission (read), which every app
    /// has.
    pub async fn can_write(&self, repo: &str, login: &str) -> Res<bool> {
        match self
            .get(&format!("/repos/{repo}/collaborators/{login}/permission"))
            .await
        {
            Ok(v) => match v["permission"].as_str() {
                Some("admin" | "write") => Ok(true),
                Some(_) => Ok(false),
                None => Err(GhError("no permission in the answer".into())),
            },
            Err(GhError(e)) if e.starts_with("404") => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// With the app JWT: the app's slug (its bot is `<slug>[bot]`).
    pub async fn app_slug(&self) -> Res<String> {
        let v = self.get("/app").await?;
        v["slug"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| GhError("no app slug in the answer".into()))
    }

    /// With the app JWT: the app's slug, and its public page on GitHub.
    pub async fn app_page(&self) -> Res<(String, Option<String>)> {
        let v = self.get("/app").await?;
        let slug = v["slug"]
            .as_str()
            .ok_or_else(|| GhError("no app slug in the answer".into()))?;
        Ok((slug.into(), v["html_url"].as_str().map(String::from)))
    }

    /// With the app JWT: the client ID of the app.
    pub async fn app_client_id(&self) -> Res<String> {
        let v = self.get("/app").await?;
        v["client_id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| GhError("no client ID in the answer".into()))
    }

    /// With the token of a person who signed in with a GitHub App: the
    /// repositories that both the person and the app may reach.
    pub async fn user_app_repos(&self) -> Res<Vec<Repo>> {
        let on = self
            .list_in("/user/installations", Some("installations"))
            .await?;
        let mut out = Vec::new();
        for i in on.iter().filter(|i| i["suspended_at"].is_null()) {
            let Some(o) = installed(i).and_then(|o| o.installation) else {
                continue;
            };
            let list = self
                .list_in(
                    &format!("/user/installations/{o}/repositories"),
                    Some("repositories"),
                )
                .await?;
            out.extend(list.iter().map(repo_of));
        }
        Ok(out)
    }

    /// With the app JWT: the installation of the app on a repository.
    pub async fn repo_installation(&self, repo: &str) -> Res<u64> {
        let v = self.get(&format!("/repos/{repo}/installation")).await?;
        v["id"]
            .as_u64()
            .ok_or_else(|| GhError("no installation ID in the answer".into()))
    }

    /// With the app JWT: the owners that have the app, each with its
    /// installation. A suspended installation gives no token: it is not here.
    pub async fn app_installations(&self) -> Res<Vec<GitOwner>> {
        Ok(self
            .list("/app/installations")
            .await?
            .iter()
            .filter(|i| i["suspended_at"].is_null())
            .filter_map(installed)
            .collect())
    }

    /// With the app JWT: the owner of an installation.
    pub async fn installation(&self, id: u64) -> Res<GitOwner> {
        installed(&self.get(&format!("/app/installations/{id}")).await?)
            .ok_or_else(|| GhError("no account in the answer".into()))
    }

    /// With the app JWT: a new installation access token and its expiry
    /// (ISO 8601). With `repos` (names without the owner), the token is
    /// limited to them.
    pub async fn create_installation_token(
        &self,
        installation: u64,
        repos: &[&str],
        permissions: Option<Value>,
    ) -> Res<(String, String)> {
        let mut body = if repos.is_empty() {
            json!({})
        } else {
            json!({"repositories": repos})
        };
        if let Some(p) = permissions {
            body["permissions"] = p;
        }
        let v = self
            .call(
                reqwest::Method::POST,
                &format!("/app/installations/{installation}/access_tokens"),
                Some(body),
            )
            .await?;
        let token = v["token"]
            .as_str()
            .ok_or_else(|| GhError("no token in the answer".into()))?;
        Ok((
            token.into(),
            v["expires_at"].as_str().unwrap_or_default().into(),
        ))
    }

    /// With an installation token: the repositories of the installation (at
    /// most 2,000).
    pub async fn installation_repos(&self) -> Res<Vec<Repo>> {
        let list = self
            .list_in("/installation/repositories", Some("repositories"))
            .await?;
        Ok(list.iter().map(repo_of).collect())
    }

    /// The HTTPS clone URL and the extra header that carries the token, so
    /// the token is never written to `.git/config`.
    pub fn git_auth(&self, repo: &str, token: &str) -> (String, String) {
        let basic = data_encoding::BASE64.encode(format!("x-access-token:{token}").as_bytes());
        (
            format!("{}/{repo}.git", self.git),
            format!("http.extraHeader=Authorization: Basic {basic}"),
        )
    }

    /// New issues and PRs of a repository that changed since `since` (ms),
    /// newest first (at most 2,000). The caller keeps those created after
    /// its watermark.
    pub async fn events_since(&self, repo: &str, since: u64) -> Res<Vec<HostEvent>> {
        let list = self
            .list(&format!(
                "/repos/{repo}/issues?state=all&sort=created&direction=desc&since={}",
                iso_of(since)
            ))
            .await?;
        Ok(issue_events(repo, &Value::Array(list)))
    }
}

/// Events from a GitHub issue list: an issue, or a PR (an issue with a
/// `pull_request` field).
pub fn issue_events(repo: &str, list: &Value) -> Vec<HostEvent> {
    let mut out = Vec::new();
    for i in list.as_array().map(Vec::as_slice).unwrap_or_default() {
        let (Some(number), Some(created)) = (
            i["number"].as_u64(),
            i["created_at"].as_str().and_then(ms_of_iso),
        ) else {
            continue;
        };
        let (kind, what) = if i.get("pull_request").is_some_and(|p| !p.is_null()) {
            (EventKind::PullRequest, "pr")
        } else {
            (EventKind::Issue, "issue")
        };
        out.push(HostEvent {
            id: format!("github:{repo}:{what}:{number}"),
            kind,
            number,
            title: i["title"].as_str().unwrap_or_default().into(),
            body: i["body"].as_str().unwrap_or_default().into(),
            url: i["html_url"].as_str().unwrap_or_default().into(),
            created,
            author: Author::github(&i["user"]),
        });
    }
    out
}

/// The decisions in GitHub reviews, in the order they were given. A comment
/// alone is no decision; a dismissed review takes one back.
fn decisions(reviews: &[Value]) -> Vec<Decision> {
    reviews
        .iter()
        .filter_map(|r| {
            let vote = match r["state"].as_str() {
                Some("APPROVED") => Vote::Approve,
                Some("CHANGES_REQUESTED") => Vote::Changes,
                Some("DISMISSED") => Vote::Dismiss,
                _ => return None,
            };
            Some(Decision {
                by: Author::github(&r["user"]),
                vote,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::review_state as state_of;
    use ether_data::types::ReviewState;

    fn review_state(reviews: &[Value]) -> ReviewState {
        state_of(&decisions(reviews))
    }

    fn r(login: &str, state: &str) -> Value {
        json!({"user": {"login": login}, "state": state, "body": ""})
    }

    #[test]
    fn review_state_follows_the_latest_decision_of_each_reviewer() {
        assert_eq!(review_state(&[]), ReviewState::None);
        assert_eq!(review_state(&[r("a", "COMMENTED")]), ReviewState::None);
        assert_eq!(review_state(&[r("a", "APPROVED")]), ReviewState::Approved);
        // A later comment keeps the approval.
        assert_eq!(
            review_state(&[r("a", "APPROVED"), r("a", "COMMENTED")]),
            ReviewState::Approved
        );
        // A request for changes wins over another reviewer's approval.
        assert_eq!(
            review_state(&[r("a", "APPROVED"), r("b", "CHANGES_REQUESTED")]),
            ReviewState::ChangesRequested
        );
        // The same reviewer approves after asking for changes.
        assert_eq!(
            review_state(&[r("b", "CHANGES_REQUESTED"), r("b", "APPROVED")]),
            ReviewState::Approved
        );
        // A dismissed review takes the decision back.
        assert_eq!(
            review_state(&[r("b", "CHANGES_REQUESTED"), r("b", "DISMISSED")]),
            ReviewState::None
        );
    }

    #[test]
    fn issue_events_tell_issues_from_prs() {
        let list = json!([
            {"number": 4, "title": "Fix it", "body": null, "html_url": "u4",
             "created_at": "2100-01-01T00:00:10Z", "pull_request": {"url": "p"}},
            {"number": 3, "title": "Broken", "body": "steps", "html_url": "u3",
             "created_at": "2100-01-01T00:00:05Z", "user": {"login": "ben", "type": "User"}},
            {"number": 2, "title": "No time"}
        ]);
        let ev = issue_events("acme/app", &list);
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0].kind, EventKind::PullRequest);
        assert_eq!(ev[0].id, "github:acme/app:pr:4");
        assert_eq!(ev[1].kind, EventKind::Issue);
        assert_eq!(ev[1].id, "github:acme/app:issue:3");
        assert_eq!(ev[1].created, 4_102_444_805_000);
        assert_eq!(ev[1].body, "steps");
    }
}
