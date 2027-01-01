//! The Azure DevOps adapter, behind the same calls as GitHub. A project's
//! repository is `project/repo` in the connection's organization, or
//! `organization/project/repo` (`ether_identity::connections` chooses the connection
//! by the organization).
//!
//! Two ways to sign in, the same for REST and for Git over HTTPS:
//!
//! - A personal access token (`Basic` with an empty user), for a personal
//!   install.
//! - Microsoft Entra (`Bearer`, an Entra token for the Azure DevOps
//!   resource), for a deployment with Entra sign-in: no secret is stored,
//!   and the token is the run's acting identity's (an agent's Agent ID
//!   agent user, or the person). See `ether_identity`.
//!
//! On the Git route a repository is `<org URL without the scheme>/<project>/<repo>`,
//! for example `dev.azure.com/acme/web/app` for
//! `https://dev.azure.com/acme/web/_git/app` ([`Ado::route_name`]).

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::events::HostEvent;
use crate::events::{Author, Decision, Vote};
use crate::github::{
    CheckSummary, Comment, GhError, Pull, PullBase, PullHead, PullRepo, ReviewComment, Reviews,
};
use crate::hosts::GitHosts;
use crate::hosts::Repo;
use ether_data::types::{EventKind, GitAuth, GitConn};
use ether_data::util::clip;
use ether_data::util::{iso_of, ms_of_iso};

pub struct Ado {
    org: String,
    token: String,
    /// The token is an Entra token (`Bearer`), not a personal access token.
    bearer: bool,
    http: reqwest::Client,
    /// The clone base: the organization URL, or the configured one.
    git: String,
    /// Hears whether the host takes the token.
    ear: Option<crate::hosts::Ear>,
}

type Res<T> = Result<T, GhError>;

const V: &str = "api-version=7.1";

/// Policy evaluations are a preview API in 7.1.
const EVALUATIONS: &str = "api-version=7.1-preview.1";
/// Work item comments are a preview API in 7.1.
const WIT_COMMENTS: &str = "api-version=7.1-preview.4";

/// The PR thread property that holds the key of an Ether comment.
pub const ETHER_KEY: &str = "ether.key";

impl Ado {
    /// With a personal access token. `org` is the organization URL, for
    /// example `https://dev.azure.com/acme`.
    pub fn new(hosts: &GitHosts, org: &str, token: &str) -> Self {
        let org = org.trim_end_matches('/').to_string();
        Ado {
            git: hosts.ado_git().unwrap_or_else(|| org.clone()),
            org,
            token: token.into(),
            bearer: false,
            http: reqwest::Client::builder()
                .user_agent("ether-node")
                .build()
                .expect("the HTTP client builds"),
            ear: None,
        }
    }

    /// With an Entra token (the acting identity's).
    pub fn bearer(hosts: &GitHosts, org: &str, token: &str) -> Self {
        Ado {
            bearer: true,
            ..Ado::new(hosts, org, token)
        }
    }

    /// The adapter of a connection with its current token: a Microsoft
    /// Entra connection sends it as a bearer token.
    pub fn for_conn(hosts: &GitHosts, conn: &GitConn, token: &str) -> Self {
        let org = conn.org.as_deref().unwrap_or("");
        if conn.auth == GitAuth::Entra {
            Ado::bearer(hosts, org, token)
        } else {
            Ado::new(hosts, org, token)
        }
    }

    /// The `Authorization` header value of a call with `token`.
    pub fn authorization(&self, token: &str) -> String {
        if self.bearer {
            format!("Bearer {token}")
        } else {
            let basic = data_encoding::BASE64.encode(format!(":{token}").as_bytes());
            format!("Basic {basic}")
        }
    }

    /// Tells `ear` whether the host takes the token.
    pub fn heard_by(mut self, ear: crate::hosts::Ear) -> Self {
        self.ear = Some(ear);
        self
    }

    async fn call(&self, method: reqwest::Method, url: &str, body: Option<Value>) -> Res<Value> {
        let mut req = self
            .http
            .request(method, url)
            .header("authorization", self.authorization(&self.token));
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
            return Err(GhError(format!("{status}: {}", clip(&text, 300))));
        }
        serde_json::from_str(&text).map_err(|e| GhError(format!("not JSON (check the token): {e}")))
    }

    fn split(repo: &str) -> (&str, &str) {
        split(repo)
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

    pub fn org_url(&self) -> &str {
        &self.org
    }

    /// The identity ID of the account that the token acts as.
    pub async fn me(&self) -> Res<String> {
        let url = format!("{}/_apis/connectionData", self.org);
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        v["authenticatedUser"]["id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| GhError("no identity in the answer".into()))
    }

    /// The entries of a list that takes `$top` and `$skip`.
    async fn pages(&self, url: &str) -> Res<Vec<Value>> {
        const TOP: usize = 100;
        let mut out: Vec<Value> = Vec::new();
        for page in 0..50 {
            let skip = page * TOP;
            let url = format!("{url}?$top={TOP}&$skip={skip}&{V}");
            let v = self.call(reqwest::Method::GET, &url, None).await?;
            let list = v["value"]
                .as_array()
                .cloned()
                .ok_or_else(|| GhError("no list in the answer".into()))?;
            let n = list.len();
            out.extend(list);
            if n < TOP {
                break;
            }
        }
        Ok(out)
    }

    /// The identity IDs (lower case) of the members of every team of the
    /// repository's project. A token needs to read projects and teams.
    pub async fn team_members(&self, repo: &str) -> Res<HashSet<String>> {
        let (p, _) = Self::split(repo);
        let teams = format!("{}/_apis/projects/{}/teams", self.org, seg(p));
        let mut out = HashSet::new();
        for t in self.pages(&teams).await? {
            let Some(id) = t["id"].as_str() else { continue };
            for m in self.pages(&format!("{teams}/{id}/members")).await? {
                if let Some(id) = m["identity"]["id"].as_str() {
                    out.insert(id.to_lowercase());
                }
            }
        }
        Ok(out)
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

    /// The default branch of a repository (`project/repo`).
    pub async fn default_branch(&self, repo: &str) -> Res<String> {
        Ok(self.repository(repo).await?.0)
    }

    /// The default branch and the ID of a repository.
    async fn repository(&self, repo: &str) -> Res<(String, String)> {
        let (p, r) = Self::split(repo);
        let v = self
            .call(
                reqwest::Method::GET,
                &format!("{}/{p}/_apis/git/repositories/{r}?{V}", self.org),
                None,
            )
            .await?;
        Ok((
            v["defaultBranch"]
                .as_str()
                .unwrap_or("refs/heads/main")
                .trim_start_matches("refs/heads/")
                .into(),
            v["id"].as_str().unwrap_or_default().into(),
        ))
    }

    /// The branches that a run never pushes: the default branch, and the
    /// branches under an enabled, blocking branch policy of the repository
    /// (or of every repository of the project). A policy on a prefix
    /// (`refs/heads/release/`) gives `release/*`.
    pub async fn branch_policy(&self, repo: &str) -> Res<(String, Vec<String>)> {
        let (default, id) = self.repository(repo).await?;
        let (p, _) = Self::split(repo);
        let url = format!("{}/{p}/_apis/policy/configurations?{V}", self.org);
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok((
            default,
            protected_of(
                v["value"].as_array().map(Vec::as_slice).unwrap_or_default(),
                &id,
            ),
        ))
    }

    /// The repository's name on the Git route: the organization URL without
    /// its scheme, the project and the repository, each name
    /// percent-encoded (a project name may have spaces).
    pub fn route_name(&self, repo: &str) -> String {
        let (p, r) = Self::split(repo);
        let org = self
            .org
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(&self.org);
        format!("{org}/{}/{}", seg(p), seg(r))
    }

    /// The organization URL: the base of the REST API.
    /// Tells the accounts of two tokens apart, without the token.
    pub fn who(&self) -> String {
        ether_data::util::sha256_hex(&self.token)[..16].into()
    }

    /// The clone URL that a sandbox uses through the egress layer: the
    /// organization's public URL (`https://dev.azure.com/<org>` or
    /// `https://<org>.visualstudio.com`), whatever address the node itself
    /// uses (a configured clone base, a test host).
    pub fn public_url(&self, repo: &str) -> String {
        let (p, r) = Self::split(repo);
        format!("{}/{}/_git/{}", public_org(&self.org), seg(p), seg(r))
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
            merged_at: (status == "completed")
                .then(|| v["closedDate"].as_str().unwrap_or("merged").into()),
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
            // Everybody can read a repository only in a public project.
            base: PullBase {
                repo: Some(PullRepo {
                    private: Some(v["repository"]["project"]["visibility"] != "public"),
                }),
            },
            body: v["description"].as_str().map(String::from),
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
            .and_then(|a| a.iter().find(|p| own_branch(p)))
            .map(|p| self.to_pull(repo, p)))
    }

    /// Every PR of a branch, open or not, newest first.
    pub async fn pulls_for(&self, repo: &str, branch: &str) -> Res<Vec<Pull>> {
        let url = self.api(
            repo,
            &format!("pullrequests?searchCriteria.sourceRefName=refs/heads/{branch}&searchCriteria.status=all&{V}"),
        );
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(v["value"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|p| own_branch(p))
            .map(|p| self.to_pull(repo, p))
            .collect())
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

    /// The Ether comments of a PR: the threads that carry the property
    /// `ether.key` (`key` is its value), and every comment text.
    pub async fn pr_comments(
        &self,
        repo: &str,
        number: u64,
    ) -> Res<Vec<(Option<String>, Comment)>> {
        let url = self.api(repo, &format!("pullrequests/{number}/threads?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let mut out = Vec::new();
        for t in v["value"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let p = &t["properties"][ETHER_KEY];
            let key = p["$value"].as_str().or(p.as_str()).map(String::from);
            for c in t["comments"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                out.push((
                    key.clone(),
                    Comment {
                        id: t["id"].as_u64().unwrap_or(0),
                        body: c["content"].as_str().unwrap_or_default().into(),
                        author: Author::ado(&c["author"]),
                    },
                ));
            }
        }
        Ok(out)
    }

    /// Adds a comment to a PR, as a closed thread (nothing to resolve) with
    /// the property `ether.key`, which the API keeps.
    pub async fn pr_comment(&self, repo: &str, number: u64, key: &str, body: &str) -> Res<Comment> {
        let url = self.api(repo, &format!("pullrequests/{number}/threads?{V}"));
        let v = self
            .call(
                reqwest::Method::POST,
                &url,
                Some(json!({
                    "comments": [{"parentCommentId": 0, "content": body, "commentType": 1}],
                    "status": "closed",
                    "properties": {ETHER_KEY: {"$type": "System.String", "$value": key}},
                })),
            )
            .await?;
        Ok(Comment {
            id: v["id"].as_u64().unwrap_or(0),
            body: body.into(),
            author: Author::ado(&v["comments"][0]["author"]),
        })
    }

    /// The comments of a work item.
    pub async fn work_item_comments(&self, repo: &str, id: u64) -> Res<Vec<Comment>> {
        let (p, _) = Self::split(repo);
        let url = format!(
            "{}/{p}/_apis/wit/workItems/{id}/comments?$top=200&{WIT_COMMENTS}",
            self.org
        );
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(v["comments"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|c| Comment {
                id: c["id"].as_u64().unwrap_or(0),
                body: c["text"].as_str().unwrap_or_default().into(),
                author: Author::ado(&c["createdBy"]),
            })
            .collect())
    }

    /// The comments of a work item with who wrote them and when, for people
    /// to read, and whether each has the mark of Ether.
    pub async fn work_talk(
        &self,
        project: &str,
        id: u64,
    ) -> Res<Vec<(crate::work::OutsideComment, bool)>> {
        let p = seg(last_of(project));
        let url = format!(
            "{}/{p}/_apis/wit/workItems/{id}/comments?$top=200&{WIT_COMMENTS}",
            self.org
        );
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(list_of(&v["comments"])
            .iter()
            .filter(|c| c["isDeleted"].as_bool() != Some(true))
            .map(|c| {
                let text = c["text"].as_str().unwrap_or_default();
                let one = crate::work::OutsideComment {
                    id: c["id"].as_u64().or(c["commentId"].as_u64()).unwrap_or(0),
                    author_name: c["createdBy"]["displayName"]
                        .as_str()
                        .unwrap_or("Someone")
                        .into(),
                    body: crate::html_text::to_markdown(text),
                    created: c["createdDate"].as_str().and_then(ms_of_iso).unwrap_or(0),
                };
                (one, text.contains("<!-- ether:"))
            })
            .collect())
    }

    /// The types of work items that a board has (requirements, tasks and
    /// bugs; not epics or test cases), and the category of each state.
    pub async fn work_kinds(&self, project: &str) -> Res<WorkKinds> {
        let at = format!("{}/{}/_apis/wit", self.org, seg(last_of(project)));
        let mut out = WorkKinds::default();
        for c in ["Requirement", "Task", "Bug"] {
            let url = format!("{at}/workitemtypecategories/Microsoft.{c}Category?{V}");
            let v = match self.call(reqwest::Method::GET, &url, None).await {
                Ok(v) => v,
                // A process need not have each category.
                Err(e) if e.0.starts_with("404") => continue,
                Err(e) => return Err(e),
            };
            for t in list_of(&v["workItemTypes"]) {
                if let Some(n) = t["name"].as_str()
                    && !out.names.iter().any(|x| x == n)
                {
                    out.names.push(n.into());
                }
            }
        }
        if out.names.is_empty() {
            return Err(GhError(format!(
                "there is no project {project}, or Ether may not read its work items"
            )));
        }
        for n in &out.names {
            let url = format!("{at}/workitemtypes/{}/states?{V}", seg(n));
            let v = self.call(reqwest::Method::GET, &url, None).await?;
            for s in list_of(&v["value"]) {
                if let (Some(name), Some(c)) = (s["name"].as_str(), s["category"].as_str()) {
                    out.states.insert((n.clone(), name.into()), c.into());
                }
            }
        }
        Ok(out)
    }

    /// The open work items of a project, the last changed first.
    pub async fn open_work(
        &self,
        project: &str,
        area: Option<&str>,
        tag: Option<&str>,
        kinds: &WorkKinds,
    ) -> Res<crate::work::Open> {
        let most = crate::work::MAX_ITEMS;
        let url = format!(
            "{}/{}/_apis/wit/wiql?$top={}&{V}",
            self.org,
            seg(last_of(project)),
            most + 1
        );
        let query = open_work_query(area, tag, kinds);
        let v = self
            .call(reqwest::Method::POST, &url, Some(json!({"query": query})))
            .await?;
        let mut ids: Vec<u64> = list_of(&v["workItems"])
            .iter()
            .filter_map(|w| w["id"].as_u64())
            .collect();
        let more = ids.len() > most;
        ids.truncate(most);
        let mut items = self.work_by_number(project, &ids, kinds).await?;
        items.retain(|i| i.column != ether_data::types::ItemState::Done);
        Ok(crate::work::Open { items, more })
    }

    /// The work items with these numbers. One that is gone, or that Ether
    /// may not read, is not in the answer.
    pub async fn work_by_number(
        &self,
        project: &str,
        ids: &[u64],
        kinds: &WorkKinds,
    ) -> Res<Vec<crate::work::Outside>> {
        let p = seg(last_of(project));
        let mut out = Vec::new();
        for part in ids.chunks(200) {
            let ids: Vec<String> = part.iter().map(u64::to_string).collect();
            let url = format!(
                "{}/{p}/_apis/wit/workitems?ids={}&errorPolicy=omit&{V}",
                self.org,
                ids.join(",")
            );
            let v = self.call(reqwest::Method::GET, &url, None).await?;
            let web = format!("{}/{p}/_workitems/edit", self.org);
            let own = |w: &&Value| {
                // An item can move to another project and keep its number.
                w["fields"]["System.TeamProject"]
                    .as_str()
                    .is_none_or(|t| t.eq_ignore_ascii_case(last_of(project)))
            };
            let items = list_of(&v["value"]).iter().filter(own);
            out.extend(items.filter_map(|w| outside(w, &web, kinds)));
        }
        Ok(out)
    }

    /// Adds a comment to a work item.
    pub async fn work_item_comment(&self, repo: &str, id: u64, body: &str) -> Res<Comment> {
        let (p, _) = Self::split(repo);
        let url = format!(
            "{}/{p}/_apis/wit/workItems/{id}/comments?{WIT_COMMENTS}",
            self.org
        );
        let v = self
            .call(reqwest::Method::POST, &url, Some(json!({"text": body})))
            .await?;
        Ok(Comment {
            id: v["id"].as_u64().unwrap_or(0),
            body: v["text"].as_str().unwrap_or(body).into(),
            author: Author::ado(&v["createdBy"]),
        })
    }

    /// The branch is on the host.
    pub async fn branch_exists(&self, repo: &str, branch: &str) -> Res<bool> {
        let url = self.api(repo, &format!("refs?filter=heads/{branch}&{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let want = format!("refs/heads/{branch}");
        Ok(v["value"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .any(|r| r["name"].as_str() == Some(want.as_str())))
    }

    pub async fn pull(&self, repo: &str, number: u64) -> Res<Pull> {
        let url = self.api(repo, &format!("pullrequests/{number}?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(self.to_pull(repo, &v))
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
            patch.insert("description".into(), json!(body));
        }
        let url = self.api(repo, &format!("pullrequests/{number}?{V}"));
        let v = self
            .call(reqwest::Method::PATCH, &url, Some(Value::Object(patch)))
            .await?;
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

    /// The checks of a PR: the statuses that pipelines and other services
    /// post, and the build validation policies, which report as policy
    /// evaluations of the PR.
    pub async fn checks(&self, repo: &str, number: u64) -> Res<CheckSummary> {
        let url = self.api(repo, &format!("pullrequests/{number}/iterations?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let iteration = v["value"]
            .as_array()
            .and_then(|a| a.iter().filter_map(|i| i["id"].as_u64()).max());
        let url = self.api(repo, &format!("pullrequests/{number}/statuses?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let mut s = status_summary(
            &v["value"].as_array().cloned().unwrap_or_default(),
            iteration,
        );
        let url = self.api(repo, &format!("pullrequests/{number}?{V}"));
        let pr = self.call(reqwest::Method::GET, &url, None).await?;
        if let Some(project_id) = pr["repository"]["project"]["id"].as_str() {
            let (p, _) = Self::split(repo);
            let url = format!(
                "{}/{p}/_apis/policy/evaluations?artifactId=vstfs:///CodeReview/CodeReviewId/{project_id}/{number}&{EVALUATIONS}",
                self.org
            );
            let v = self.call(reqwest::Method::GET, &url, None).await?;
            let source = pr["lastMergeSourceCommit"]["commitId"].as_str();
            let b = build_policy_summary(
                &v["value"].as_array().cloned().unwrap_or_default(),
                source,
                &format!("{}/{p}", self.org),
            );
            s.pending += b.pending;
            s.passed += b.passed;
            s.failed.extend(b.failed);
            s.details.push_str(&b.details);
        }
        Ok(s)
    }

    /// The comments of the PR threads, and the votes of the reviewers, from
    /// anybody: `ether_identity::authors::judge` keeps the trusted ones.
    pub async fn reviews(&self, repo: &str, number: u64) -> Res<Reviews> {
        let url = self.api(repo, &format!("pullrequests/{number}/threads?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        let mut out = Vec::new();
        for t in v["value"].as_array().cloned().unwrap_or_default() {
            // Azure DevOps paths start at the repository root with a slash.
            let path = t["threadContext"]["filePath"]
                .as_str()
                .map(|p| p.trim_start_matches('/').to_string());
            for c in t["comments"].as_array().cloned().unwrap_or_default() {
                if c["commentType"].as_str() == Some("system")
                    || c["isDeleted"].as_bool() == Some(true)
                {
                    continue;
                }
                out.push(ReviewComment {
                    id: t["id"].as_u64().unwrap_or(0) * 1000 + c["id"].as_u64().unwrap_or(0),
                    body: c["content"].as_str().unwrap_or_default().into(),
                    path: path.clone(),
                    line: t["threadContext"]["rightFileStart"]["line"].as_u64(),
                    name: c["author"]["displayName"]
                        .as_str()
                        .unwrap_or("reviewer")
                        .into(),
                    author: Author::ado(&c["author"]),
                });
            }
        }
        out.sort_by_key(|c| c.id);
        let url = self.api(repo, &format!("pullrequests/{number}/reviewers?{V}"));
        let v = self.call(reqwest::Method::GET, &url, None).await?;
        Ok(Reviews {
            comments: out,
            decisions: votes(v["value"].as_array().map(Vec::as_slice).unwrap_or_default()),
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
                "{}/{p}/_apis/wit/workitems?ids={}&fields=System.Title,System.Description,System.CreatedDate,System.CreatedBy&{V}",
                self.org,
                ids.join(",")
            );
            let items = self.call(reqwest::Method::GET, &url, None).await?;
            let named = repo.rsplit_once('/').map_or(repo, |(n, _)| n);
            out.extend(work_item_events(&self.org, named, &items));
        }
        Ok(out)
    }

    /// The clone URL and the header with the token: `Basic` for a personal
    /// access token, `Bearer` for an Entra token.
    pub fn git_auth(&self, repo: &str, token: &str) -> (String, String) {
        let (p, r) = Self::split(repo);
        (
            format!("{}/{}/_git/{}", self.git, seg(p), seg(r)),
            format!(
                "http.extraHeader=Authorization: {}",
                self.authorization(token)
            ),
        )
    }
}

/// One path segment: letters, digits and `-._~` stay, the rest is
/// percent-encoded.
fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The protected branches from the branch policy configurations of a
/// project, for the repository `repo_id`.
fn protected_of(configs: &[Value], repo_id: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in configs {
        if c["isEnabled"].as_bool() != Some(true)
            || c["isBlocking"].as_bool() != Some(true)
            || c["isDeleted"].as_bool() == Some(true)
        {
            continue;
        }
        for s in c["settings"]["scope"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let repo_ok = match s["repositoryId"].as_str() {
                None => true,
                Some(id) => id.eq_ignore_ascii_case(repo_id),
            };
            let Some(name) = s["refName"]
                .as_str()
                .and_then(|r| r.strip_prefix("refs/heads/"))
            else {
                continue;
            };
            if !repo_ok || name.is_empty() {
                continue;
            }
            let b = if s["matchKind"].as_str() == Some("Prefix") {
                format!("{name}*")
            } else {
                name.to_string()
            };
            if !out.contains(&b) {
                out.push(b);
            }
        }
    }
    out
}

/// The Azure DevOps resource of an Entra token: the application ID of Azure
/// DevOps, the same in every tenant (scope `<id>/.default`).
pub const ADO_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";

/// The types of work items of a project's board, and the category of each
/// state (by type and state name).
#[derive(Clone, Debug, Default)]
pub struct WorkKinds {
    pub names: Vec<String>,
    pub states: std::collections::HashMap<(String, String), String>,
}

fn list_of(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn last_of(project: &str) -> &str {
    project.rsplit('/').next().unwrap_or(project)
}

/// A string of WIQL.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The WIQL query for the open items, the last changed first.
fn open_work_query(area: Option<&str>, tag: Option<&str>, kinds: &WorkKinds) -> String {
    let list = |names: &[String]| {
        names
            .iter()
            .map(|n| quoted(n))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut q = format!(
        "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
         AND [System.WorkItemType] IN ({})",
        list(&kinds.names)
    );
    // The states that close each type that has them. One that closes only
    // some of the types is sorted out after the read.
    let closes = |c: &String| matches!(c.as_str(), "Completed" | "Removed");
    let mut closed: Vec<String> = Vec::new();
    for ((_, state), _) in kinds.states.iter().filter(|(_, c)| closes(c)) {
        let mut all = kinds.states.iter().filter(|((_, s), _)| s == state);
        if !closed.contains(state) && all.all(|(_, c)| closes(c)) {
            closed.push(state.clone());
        }
    }
    closed.sort();
    if !closed.is_empty() {
        q.push_str(&format!(" AND [System.State] NOT IN ({})", list(&closed)));
    }
    if let Some(a) = area {
        q.push_str(&format!(" AND [System.AreaPath] UNDER {}", quoted(a)));
    }
    if let Some(t) = tag {
        q.push_str(&format!(" AND [System.Tags] CONTAINS {}", quoted(t)));
    }
    q.push_str(" ORDER BY [System.ChangedDate] DESC");
    q
}

/// A work item of a list; none for one that Azure DevOps left out.
fn outside(w: &Value, web: &str, kinds: &WorkKinds) -> Option<crate::work::Outside> {
    use crate::work::{column, field};
    let number = w["id"].as_u64()?;
    let f = &w["fields"];
    let text = |k: &str| f[k].as_str().unwrap_or_default().to_string();
    let (kind, state) = (text("System.WorkItemType"), text("System.State"));
    // A bug has its steps in place of a description.
    let parts = [
        ("", "System.Description"),
        ("## Steps\n\n", "Microsoft.VSTS.TCM.ReproSteps"),
        (
            "## Acceptance criteria\n\n",
            "Microsoft.VSTS.Common.AcceptanceCriteria",
        ),
    ];
    let body: Vec<String> = parts
        .iter()
        .map(|(head, k)| (head, field(&f[*k])))
        .filter(|(_, t)| !t.is_empty())
        .map(|(head, t)| format!("{head}{t}"))
        .collect();
    let category = kinds.states.get(&(kind.clone(), state.clone()));
    let at = |k: &str| f[k].as_str().and_then(ms_of_iso).unwrap_or(0);
    Some(crate::work::Outside {
        number,
        column: column(category.map(String::as_str), &state),
        title: crate::events::one_line(&text("System.Title")),
        body: body.join("\n\n"),
        assigned_to: f["System.AssignedTo"]["displayName"]
            .as_str()
            .map(String::from),
        created: at("System.CreatedDate"),
        changed: at("System.ChangedDate"),
        url: format!("{web}/{number}"),
        kind,
        state,
    })
}

/// The scope of an Entra token for Azure DevOps.
pub fn ado_scope() -> String {
    format!("{ADO_RESOURCE}/.default")
}

/// The project and the repository of a name, with or without the
/// organization before them.
pub fn split(repo: &str) -> (&str, &str) {
    let (project, r) = repo.rsplit_once('/').unwrap_or((repo, repo));
    (project.rsplit('/').next().unwrap_or(project), r)
}

/// The organization in a repository name, if the name has one.
pub fn org_in(repo: &str) -> Option<&str> {
    let (project, _) = repo.rsplit_once('/')?;
    project.split_once('/').map(|(org, _)| org)
}

/// The name of an organization from its URL (`https://dev.azure.com/<name>`
/// or `https://<name>.visualstudio.com`).
pub fn org_name(org: &str) -> String {
    let public = public_org(org);
    let rest = public.strip_prefix("https://").unwrap_or(&public);
    match rest.split_once('/') {
        Some((_, path)) => path.split('/').next().unwrap_or(path),
        None => rest.split('.').next().unwrap_or(rest),
    }
    .to_string()
}

/// Events from an Azure DevOps PR list.
pub fn pr_events(org: &str, repo: &str, v: &Value) -> Vec<HostEvent> {
    let (p, r) = split(repo);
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
            author: Author::ado(&pr["createdBy"]),
        });
    }
    out
}

/// Events from an Azure DevOps work item list (`_apis/wit/workitems`).
/// `project` is the project as the repository's name has it: with the
/// organization when the name has one, so that the items of two projects of
/// one name do not get one ID.
pub fn work_item_events(org: &str, project: &str, v: &Value) -> Vec<HostEvent> {
    let p = project.rsplit('/').next().unwrap_or(project);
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
            url: format!("{org}/{p}/_workitems/edit/{number}"),
            created,
            author: Author::ado(&f["System.CreatedBy"]),
        });
    }
    out
}

/// The checks of a PR from its statuses. A status of an older iteration (an
/// earlier push) does not count, and of each status name only the latest
/// counts: a pipeline posts `pending`, then `failed`, and again on a new push.
fn status_summary(statuses: &[Value], iteration: Option<u64>) -> CheckSummary {
    let mut latest: Vec<(String, u64, &Value)> = Vec::new();
    for st in statuses {
        if let (Some(it), Some(of)) = (iteration, st["iterationId"].as_u64())
            && of != it
        {
            continue;
        }
        let genre = st["context"]["genre"].as_str().unwrap_or_default();
        let name = st["context"]["name"].as_str().unwrap_or("check");
        let key = if genre.is_empty() {
            name.to_string()
        } else {
            format!("{genre}/{name}")
        };
        let id = st["id"].as_u64().unwrap_or(0);
        match latest.iter_mut().find(|(k, _, _)| *k == key) {
            Some(e) if e.1 <= id => *e = (key, id, st),
            Some(_) => {}
            None => latest.push((key, id, st)),
        }
    }
    let mut s = CheckSummary {
        pending: 0,
        failed: Vec::new(),
        passed: 0,
        details: String::new(),
    };
    for (_, _, st) in latest {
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
    s
}

/// The type ID of the build validation policy in Azure DevOps.
const BUILD_POLICY: &str = "0609b952-1397-4640-95ec-e00a01b2c241";

/// The checks of a PR from its build validation policies (policy
/// evaluations). Other policies (reviewers, work items, comments) are not
/// checks. An evaluation of an older source commit (an earlier push) does not
/// count, the same as a status of an older iteration; an expired build is
/// pending until the policy builds again. `project_url` is the organization
/// URL with the project, for the build link.
fn build_policy_summary(evals: &[Value], source: Option<&str>, project_url: &str) -> CheckSummary {
    let mut s = CheckSummary {
        pending: 0,
        failed: Vec::new(),
        passed: 0,
        details: String::new(),
    };
    for e in evals {
        let conf = &e["configuration"];
        let is_build = conf["type"]["id"].as_str() == Some(BUILD_POLICY)
            || conf["type"]["displayName"].as_str() == Some("Build");
        if !is_build || conf["isEnabled"].as_bool() == Some(false) {
            continue;
        }
        let ctx = &e["context"];
        let built = ctx["lastMergeSourceCommitId"]
            .as_str()
            .or_else(|| ctx["lastMergeSourceCommit"].as_str());
        if let (Some(built), Some(source)) = (built, source)
            && !built.eq_ignore_ascii_case(source)
        {
            continue;
        }
        let name = ctx["buildDefinitionName"]
            .as_str()
            .or_else(|| conf["settings"]["displayName"].as_str())
            .unwrap_or("build")
            .to_string();
        let expired = ctx["isExpired"].as_bool() == Some(true);
        match e["status"].as_str() {
            Some("notApplicable") => {}
            _ if expired => s.pending += 1,
            Some("approved") => s.passed += 1,
            Some(st @ ("rejected" | "broken")) => {
                let link = ctx["buildId"]
                    .as_u64()
                    .map(|id| format!("{project_url}/_build/results?buildId={id}"))
                    .unwrap_or_default();
                s.details.push_str(&format!(
                    "## {name}\n{link}\nBuild validation policy: {st}\n"
                ));
                s.failed.push(name);
            }
            // queued, running
            _ => s.pending += 1,
        }
    }
    s
}

/// The PR's branch is in the repository itself. A fork can have a branch with
/// the same name, and its PR is not Ether's.
fn own_branch(pr: &Value) -> bool {
    pr["forkSource"].is_null()
}

/// The decisions in Azure DevOps votes: 10 approved, 5 approved with
/// suggestions, 0 no vote, -5 waiting for the author, -10 rejected.
fn votes(reviewers: &[Value]) -> Vec<Decision> {
    reviewers
        .iter()
        .filter_map(|r| {
            let vote = match r["vote"].as_i64()? {
                0 => return None,
                v if v > 0 => Vote::Approve,
                _ => Vote::Changes,
            };
            Some(Decision {
                by: Author::ado(r),
                vote,
            })
        })
        .collect()
}

/// The public URL of an organization URL: itself on `dev.azure.com` or
/// `*.visualstudio.com`, else `https://dev.azure.com/<last segment>`.
pub fn public_org(org: &str) -> String {
    let rest = org.split_once("://").map(|(_, r)| r).unwrap_or(org);
    let rest = rest.trim_end_matches('/');
    let host = rest
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if host == "dev.azure.com" || host.ends_with(".visualstudio.com") {
        return format!("https://{rest}");
    }
    let name = rest.rsplit('/').next().unwrap_or_default();
    format!("https://dev.azure.com/{name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::review_state;
    use ether_data::types::ReviewState;

    fn vote_state(list: &[i64]) -> ReviewState {
        let list: Vec<Value> = list
            .iter()
            .enumerate()
            .map(|(i, v)| json!({"id": format!("id-{i}"), "vote": v}))
            .collect();
        review_state(&votes(&list))
    }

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
            {"id": 31, "fields": {"System.Title": "Bug", "System.CreatedDate": "2100-01-01T00:01:00Z",
                "System.CreatedBy": {"displayName": "Ben", "uniqueName": "ben@example.test", "id": "id-ben"}}}
        ]});
        let ev = work_item_events(org, "web", &items);
        assert_eq!(ev[0].id, "ado:web:workitem:31");
        // A name with the organization: in the ID, not in the URL.
        let named = work_item_events(org, "acme/web", &items);
        assert_eq!(named[0].id, "ado:acme/web:workitem:31");
        assert_eq!(named[0].url, ev[0].url);
        let named = pr_events(org, "acme/web/app", &prs);
        assert_eq!(named[0].id, "ado:acme/web/app:pr:9");
        assert_eq!(named[0].url, format!("{org}/web/_git/app/pullrequest/9"));
        assert_eq!(ev[0].kind, EventKind::Issue);
        assert_eq!(ev[0].created, 4_102_444_860_000);
    }

    #[test]
    fn the_query_has_the_open_items_that_fit() {
        let mut k = WorkKinds {
            names: vec!["Task".into(), "Bug".into()],
            ..Default::default()
        };
        for (t, s, c) in [
            ("Task", "Closed", "Completed"),
            ("Bug", "Closed", "Completed"),
            ("Task", "Resolved", "Completed"),
            ("Bug", "Resolved", "Resolved"),
            ("Task", "New", "Proposed"),
        ] {
            k.states.insert((t.into(), s.into()), c.into());
        }
        assert_eq!(
            open_work_query(Some("Web\\O'Brien"), Some("ether"), &k),
            "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
             AND [System.WorkItemType] IN ('Task', 'Bug') AND [System.State] NOT IN ('Closed') \
             AND [System.AreaPath] UNDER 'Web\\O''Brien' AND [System.Tags] CONTAINS 'ether' \
             ORDER BY [System.ChangedDate] DESC"
        );
    }

    #[test]
    fn a_name_may_have_the_organization() {
        assert_eq!(split("web/app"), ("web", "app"));
        assert_eq!(split("acme/web/app"), ("web", "app"));
        assert_eq!(org_in("web/app"), None);
        assert_eq!(org_in("acme/web/app"), Some("acme"));
        assert_eq!(org_name("https://dev.azure.com/acme/"), "acme");
        assert_eq!(org_name("https://acme.visualstudio.com"), "acme");
        assert_eq!(org_name("http://127.0.0.1:9/globex"), "globex");
    }

    fn st(id: u64, iteration: Option<u64>, name: &str, state: &str) -> Value {
        let mut v = json!({"id": id, "state": state, "context": {"genre": "ci", "name": name}});
        if let Some(i) = iteration {
            v["iterationId"] = json!(i);
        }
        v
    }

    #[test]
    fn only_the_latest_status_of_each_name_in_the_last_iteration_counts() {
        // A pipeline posts pending, then failed.
        let s = status_summary(
            &[
                st(1, Some(1), "build", "pending"),
                st(2, Some(1), "build", "failed"),
            ],
            Some(1),
        );
        assert_eq!(
            (s.pending, s.passed, s.failed.clone()),
            (0, 0, vec!["build".to_string()])
        );
        // The fix push makes iteration 2: the failure of iteration 1 is old.
        let all = [
            st(1, Some(1), "build", "failed"),
            st(3, Some(2), "build", "pending"),
        ];
        let s = status_summary(&all, Some(2));
        assert_eq!((s.pending, s.passed, s.failed.len()), (1, 0, 0));
        let all = [
            st(1, Some(1), "build", "failed"),
            st(4, Some(2), "build", "succeeded"),
        ];
        let s = status_summary(&all, Some(2));
        assert_eq!((s.pending, s.passed, s.failed.len()), (0, 1, 0));
        // A status of the whole PR (no iteration) counts in every iteration.
        let s = status_summary(&[st(5, None, "lint", "failed")], Some(3));
        assert_eq!(s.failed, vec!["lint".to_string()]);
    }

    #[test]
    fn a_pull_request_has_the_number_of_checks_in_each_state() {
        let all = [
            st(1, Some(1), "build", "succeeded"),
            st(2, Some(1), "docs", "succeeded"),
            st(3, Some(1), "lint", "failed"),
            st(4, Some(1), "e2e", "pending"),
        ];
        let n = status_summary(&all, Some(1)).counts().unwrap();
        assert_eq!((n.passed, n.failed, n.running, n.total), (2, 1, 1, 4));
        assert_eq!(status_summary(&[], Some(1)).counts(), None);
    }

    fn ev(status: &str, source: Option<&str>, build: Option<u64>) -> Value {
        let mut ctx = json!({"buildDefinitionName": "CI"});
        if let Some(c) = source {
            ctx["lastMergeSourceCommitId"] = json!(c);
        }
        if let Some(b) = build {
            ctx["buildId"] = json!(b);
        }
        json!({
            "status": status,
            "configuration": {"isEnabled": true, "isBlocking": true,
                "type": {"id": BUILD_POLICY, "displayName": "Build"}},
            "context": ctx,
        })
    }

    #[test]
    fn build_policies_of_the_current_source_commit_are_checks() {
        let url = "https://dev.azure.com/acme/web";
        let sum = |evals: &[Value]| {
            let s = build_policy_summary(evals, Some("abc"), url);
            (s.pending, s.passed, s.failed, s.details)
        };
        // Queued and running are pending; approved passes.
        assert_eq!(sum(&[ev("queued", None, None)]).0, 1);
        assert_eq!(sum(&[ev("running", Some("abc"), Some(7))]).0, 1);
        assert_eq!(sum(&[ev("approved", Some("abc"), Some(7))]).1, 1);
        // Rejected and broken fail, with the build link.
        let (_, _, failed, details) = sum(&[ev("rejected", Some("abc"), Some(7))]);
        assert_eq!(failed, vec!["CI".to_string()]);
        assert!(
            details.contains("https://dev.azure.com/acme/web/_build/results?buildId=7"),
            "{details}"
        );
        assert_eq!(sum(&[ev("broken", Some("ABC"), None)]).2.len(), 1);
        // A build of an earlier push does not count.
        assert_eq!(
            sum(&[ev("rejected", Some("old"), Some(6))]),
            (0, 0, vec![], String::new())
        );
        // An expired build waits for a new one.
        let mut expired = ev("approved", Some("abc"), Some(7));
        expired["context"]["isExpired"] = json!(true);
        assert_eq!(sum(&[expired]).0, 1);
        // Other policies, disabled policies and not applicable ones are not
        // checks.
        let mut reviewers = ev("rejected", None, None);
        reviewers["configuration"]["type"] = json!({"id": "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd", "displayName": "Minimum number of reviewers"});
        let mut disabled = ev("rejected", Some("abc"), None);
        disabled["configuration"]["isEnabled"] = json!(false);
        assert_eq!(
            sum(&[reviewers, disabled, ev("notApplicable", None, None)]),
            (0, 0, vec![], String::new())
        );
    }

    #[test]
    fn a_repository_has_one_clear_name_on_the_git_route() {
        let h = GitHosts::default();
        let a = Ado::bearer(&h, "https://dev.azure.com/acme/", "t");
        assert_eq!(a.route_name("web/app"), "dev.azure.com/acme/web/app");
        assert_eq!(
            a.route_name("Web App/my.repo"),
            "dev.azure.com/acme/Web%20App/my.repo"
        );
        let (url, header) = a.git_auth("Web App/app", "tok");
        assert_eq!(url, "https://dev.azure.com/acme/Web%20App/_git/app");
        assert_eq!(header, "http.extraHeader=Authorization: Bearer tok");
        // An organization on the old host name keeps it.
        let old = Ado::new(&h, "https://acme.visualstudio.com", "pat");
        assert_eq!(old.route_name("web/app"), "acme.visualstudio.com/web/app");
        let (_, header) = old.git_auth("web/app", "pat");
        let basic = data_encoding::BASE64.encode(b":pat");
        assert_eq!(
            header,
            format!("http.extraHeader=Authorization: Basic {basic}")
        );
    }

    #[test]
    fn blocking_branch_policies_protect_their_branches() {
        let p = |enabled: bool, blocking: bool, repo: Option<&str>, r: &str, kind: &str| {
            json!({"isEnabled": enabled, "isBlocking": blocking, "settings": {"scope": [
                {"repositoryId": repo, "refName": r, "matchKind": kind}
            ]}})
        };
        let configs = [
            p(true, true, Some("R1"), "refs/heads/main", "Exact"),
            p(true, true, None, "refs/heads/release/", "Prefix"),
            p(true, true, Some("r1"), "refs/heads/main", "Exact"),
            // Not this repository, not blocking, disabled, not a branch.
            p(true, true, Some("r2"), "refs/heads/other", "Exact"),
            p(true, false, Some("r1"), "refs/heads/soft", "Exact"),
            p(false, true, Some("r1"), "refs/heads/off", "Exact"),
            p(true, true, Some("r1"), "refs/tags/v1", "Exact"),
        ];
        assert_eq!(protected_of(&configs, "r1"), vec!["main", "release/*"]);
    }

    #[test]
    fn votes_make_the_review_state() {
        assert_eq!(vote_state(&[]), ReviewState::None);
        assert_eq!(vote_state(&[0, 10]), ReviewState::Approved);
        assert_eq!(vote_state(&[5]), ReviewState::Approved);
        assert_eq!(vote_state(&[10, -5]), ReviewState::ChangesRequested);
        assert_eq!(vote_state(&[-10]), ReviewState::ChangesRequested);
    }
}
