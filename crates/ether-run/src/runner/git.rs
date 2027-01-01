//! The repositories of a run: with which credential, and how they get into its
//! work folder.

use super::*;

pub(super) struct GitCtx {
    pub(super) host: Host,
    pub(super) token: String,
    pub(super) author: (String, String),
}

impl GitCtx {
    /// The Git context of `run` for `repo`. In the run, `sandbox` is its sandbox, which
    /// acts as the run's bound identity (see [`ether_identity::sandbox::bind`]);
    /// after it (watching the PR), None: the run's acting identity.
    pub(super) async fn for_repo(
        app: &Runs,
        run: &Run,
        repo: &RunRepo,
        sandbox: Option<&str>,
    ) -> Res<GitCtx> {
        let name = Some(repo.name.as_str());
        let (conn, token, host) = match sandbox {
            Some(s) => {
                ether_identity::sandbox::token_for_sandbox(&app.credentials, s, repo.host, name)
                    .await?
            }
            None => {
                ether_identity::connections::git_conn(
                    &app.credentials,
                    repo.host,
                    &run.acts_as,
                    name,
                )
                .await?
            }
        };
        let author = match (&run.acts_as, &host) {
            (ActsAs::Agent { .. }, _) => (
                format!("{} (Ether agent)", run.worker),
                "agent@ether.invalid".to_string(),
            ),
            // Microsoft Entra: the person themself.
            (ActsAs::Owner { person }, Host::Ado(_)) if conn.auth == GitAuth::Entra => {
                match app.spaces.get::<Person>(DEPLOYMENT, person).await? {
                    Some(p) => (
                        p.name.clone(),
                        p.email.unwrap_or_else(|| "ether@ether.invalid".into()),
                    ),
                    None => (conn.login.clone(), "ether@ether.invalid".into()),
                }
            }
            // An installation token has no `/user`: the app's bot is the actor.
            (ActsAs::Owner { .. }, Host::Github(_)) if conn.auth == GitAuth::App => {
                (conn.login.clone(), "ether@users.noreply.github.com".into())
            }
            (ActsAs::Owner { .. }, Host::Github(gh)) => gh
                .identity()
                .await
                .unwrap_or((conn.login.clone(), "ether@users.noreply.github.com".into())),
            (ActsAs::Owner { .. }, Host::Ado(_)) => {
                (conn.login.clone(), "ether@ether.invalid".into())
            }
        };
        Ok(GitCtx {
            host,
            token,
            author,
        })
    }

    pub(super) async fn default_branch(&self, repo: &str) -> String {
        match &self.host {
            Host::Github(gh) => gh.default_branch(repo).await.ok(),
            Host::Ado(a) => a.default_branch(repo).await.ok(),
        }
        .unwrap_or_else(|| "main".into())
    }

    pub(super) fn auth(&self, repo: &str) -> (String, String) {
        match &self.host {
            Host::Github(gh) => gh.git_auth(repo, &self.token),
            Host::Ado(a) => a.git_auth(repo, &self.token),
        }
    }

    /// The Git route of a run on `repo` and `branch`: the sandbox names the
    /// repository `<host>/<repo>` (on Azure DevOps
    /// `<org URL without the scheme>/<project>/<repo>`, see
    /// [`ether_git::ado::Ado::route_name`]), and the node adds the run's
    /// credential at each call. A project's policy narrows the node's limits.
    pub(super) fn route(
        &self,
        run: &Run,
        sandbox: &str,
        repo: &RunRepo,
        project: Option<&Project>,
        limits: ether_data::parts::GitLimits,
        mirror: Option<PathBuf>,
    ) -> ether_run_tokens::GitRoute {
        let branch = repo.branch.clone().unwrap_or_default();
        let repo = repo.name.as_str();
        let (upstream, _) = self.auth(repo);
        let host = upstream
            .split_once("://")
            .map(|(_, r)| r)
            .unwrap_or(&upstream)
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let git = project.and_then(|p| p.git.clone()).unwrap_or_default();
        let name = match &self.host {
            Host::Github(_) => format!("{host}/{repo}"),
            Host::Ado(a) => a.route_name(repo),
        };
        let public = match &self.host {
            Host::Github(_) => format!("https://github.com/{repo}.git"),
            Host::Ado(a) => a.public_url(repo),
        };
        ether_run_tokens::GitRoute {
            epoch: run.lease_epoch,
            name,
            upstream,
            public: Some(public),
            branch,
            read_only: run.helper.is_some(),
            cred: ether_run_tokens::GitCred::Conn {
                host: match self.host {
                    Host::Github(_) => GitHost::Github,
                    Host::Ado(_) => GitHost::AzureDevops,
                },
                sandbox: sandbox.into(),
                repo: repo.into(),
            },
            guard: None,
            protected: git.protected,
            limits: limits.narrow(git.limits),
            mirror,
        }
    }
}

/// The clone of a run's workspace: a full clone. Never a partial clone
/// (`--filter`): git fetches missing objects later, at checkout or in the
/// sandbox, and only the clone carries the token.
pub(super) fn clone_args<'a>(header: &'a str, url: &'a str, folder: &'a str) -> [&'a str; 7] {
    ["-c", header, "clone", "--no-checkout", "-q", url, folder]
}

/// A repository of a run, with what the node needs to serve it.
pub(super) struct RepoGit {
    pub(super) repo: RunRepo,
    pub(super) ctx: GitCtx,
}

/// A repository whose branch is on the host: its head, and whether this ship
/// pushed it.
pub(super) struct Pushed<'a> {
    pub(super) git: &'a RepoGit,
    pub(super) head: String,
    pub(super) pushed: bool,
    /// The commits of the branch, if the runner counts them.
    pub(super) commits: Option<u32>,
}

pub(super) async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        // A run that a stop leaves (see `Node::stop`) ends its git too.
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // Never show the auth header in an error.
        let err: String = err
            .lines()
            .filter(|l| !l.contains("Authorization"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            err.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Where the work folder left the base branch: the newest commit that both
/// have. A run's change is counted from it, so what others merged into the
/// base since then is no change of the run. None if they have none in common.
pub(super) async fn left_base(dir: &Path, base: &str) -> Option<String> {
    let base = format!("refs/remotes/origin/{base}");
    let sha = git(dir, &["merge-base", &base, "HEAD"]).await.ok()?;
    Some(sha.trim().to_string()).filter(|s| !s.is_empty())
}

impl Job {
    /// The Git side of each repository of the run, with its base and the run
    /// branch: the same name in each. The ones that Ether cannot reach, with
    /// why; an error if it reaches none.
    pub(super) async fn gits(
        &self,
        sandbox: &str,
    ) -> Result<(Vec<RepoGit>, Vec<(String, String)>), String> {
        let app = self.app();
        let all = futures_util::future::join_all(self.run.repos.iter().map(|r| async move {
            let ctx = GitCtx::for_repo(app, &self.run, r, Some(sandbox)).await?;
            let mut repo = r.clone();
            if repo.base.is_none() {
                repo.base = Some(ctx.default_branch(&r.name).await);
            }
            Ok::<_, SpaceError>(RepoGit { repo, ctx })
        }))
        .await;
        let (mut gits, mut failed) = (Vec::new(), Vec::new());
        for (r, g) in self.run.repos.iter().zip(all) {
            match g {
                Ok(g) => gits.push(g),
                Err(e) => failed.push((r.name.clone(), e.to_string())),
            }
        }
        if gits.is_empty() && !failed.is_empty() {
            return Err(match failed.as_slice() {
                [(_, why)] => why.clone(),
                _ => format!(
                    "Ether can reach none of the {} repositories:\n{}",
                    failed.len(),
                    lines(&failed)
                ),
            });
        }
        if gits.iter().any(|g| g.repo.branch.is_none()) {
            let t = title_of_run(app, &self.space, &self.run.thread).await;
            let id = &self.run.id[self.run.id.len() - 6..];
            for g in gits.iter_mut().filter(|g| g.repo.branch.is_none()) {
                g.repo.branch = Some(format!("ether/{}-{id}", ether_runs::slug(&t)));
            }
        }
        Ok((gits, failed))
    }

    /// What the agent hears of its work in repositories that left the list.
    pub(super) fn left_note(&self) -> String {
        let left: Vec<&str> = self
            .diff
            .iter()
            .filter(|e| !self.run.repos.iter().any(|r| r.key() == diff_key(e)))
            .filter_map(|e| e["name"].as_str())
            .collect();
        match left.is_empty() {
            true => String::new(),
            false => format!(
                " Not in the task any more, so their folders are not there: {}. Ether keeps your \
                 last change in them.",
                left.join(", ")
            ),
        }
    }

    /// The stdio path: a fresh full clone of the run's one repository in its
    /// folder of `ws`, with the saved change on top. Also what the agent must
    /// know of kept changes that did not fit.
    pub(super) async fn clone_here(
        &self,
        g: &RepoGit,
        ws: &Path,
    ) -> Result<Option<String>, String> {
        let (url, header) = g.ctx.auth(&g.repo.name);
        let (base, branch) = (
            g.repo.base.clone().unwrap_or_default(),
            g.repo.branch.clone().unwrap_or_default(),
        );
        git(ws, &clone_args(&header, &url, &g.repo.folder)).await?;
        let dir = ws.join(&g.repo.folder);
        if git(&dir, &["for-each-ref", "--count=1"])
            .await?
            .trim()
            .is_empty()
        {
            return Err(ether_data::failure::empty_repo(&g.repo.name));
        }
        git(&dir, &["checkout", "-q", &base]).await?;
        git(&dir, &["checkout", "-q", "-B", &branch]).await?;
        // A pushed branch: start from it.
        let pushed = git(&dir, &["-c", &header, "fetch", "-q", "origin", &branch])
            .await
            .is_ok();
        if pushed {
            git(&dir, &["reset", "-q", "--hard", "FETCH_HEAD"]).await?;
        }
        let mut base_sha = match left_base(&dir, &base).await {
            Some(sha) => sha,
            None => git(&dir, &["rev-parse", &format!("origin/{base}")])
                .await?
                .trim()
                .to_string(),
        };
        let key = g.repo.key();
        let diff = self.diff.iter().find(|e| diff_key(e) == key);
        // Kept changes are in no branch: they go on from the commit where
        // they started, also when the base has moved on.
        let kept = g.repo.kept;
        if kept
            && !pushed
            && let Some(s) = diff.and_then(|e| e["start"].as_str())
            && git(&dir, &["cat-file", "-e", &format!("{s}^{{commit}}")])
                .await
                .is_ok()
        {
            git(&dir, &["reset", "-q", "--hard", s]).await?;
            base_sha = s.to_string();
        }
        std::fs::write(self.work.join("base"), &base_sha).map_err(|e| e.to_string())?;
        let start = git(&dir, &["rev-parse", "HEAD"]).await?.trim().to_string();
        std::fs::write(self.work.join("start"), &start).map_err(|e| e.to_string())?;
        // The saved change goes back on top only when the branch is where the
        // run started; else it is pushed already, or it is kept and goes on
        // the branch as it is now.
        let same = diff.is_some_and(|e| e["start"].as_str() == Some(start.as_str()));
        if let Some(text) = diff
            .and_then(|e| e["restore"].as_str())
            .filter(|t| !t.is_empty())
            && (same || kept)
        {
            std::fs::write(self.work.join("saved.diff"), text).map_err(|e| e.to_string())?;
            let p = self.work.join("saved.diff").to_string_lossy().into_owned();
            if !same {
                return merge_kept(&dir, &g.repo.folder, &p, text, self.run.ship_only).await;
            }
            git(&dir, &["apply", "--index", "--whitespace=nowarn", &p]).await?;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod left_base_tests {
    use super::*;

    /// What others merged into the base moves nothing; a merge of the base does.
    #[tokio::test]
    async fn the_change_is_counted_from_where_the_branch_left_the_base() {
        let tmp = tempfile::TempDir::new().unwrap();
        let d = tmp.path();
        let g = async |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            git(d, &[&who, args].concat()).await.unwrap()
        };
        let main = async || g(&["update-ref", "refs/remotes/origin/main", "main"]).await;
        g(&["init", "-q", "-b", "main"]).await;
        g(&["commit", "-q", "--allow-empty", "-m", "first"]).await;
        main().await;
        let first = g(&["rev-parse", "HEAD"]).await.trim().to_string();
        g(&["checkout", "-q", "-b", "ether/x"]).await;
        g(&["commit", "-q", "--allow-empty", "-m", "of the run"]).await;
        g(&["checkout", "-q", "main"]).await;
        g(&["commit", "-q", "--allow-empty", "-m", "of others"]).await;
        main().await;
        let newest = g(&["rev-parse", "HEAD"]).await.trim().to_string();
        g(&["checkout", "-q", "ether/x"]).await;
        assert_eq!(left_base(d, "main").await, Some(first));
        g(&["merge", "-q", "--no-edit", "origin/main"]).await;
        assert_eq!(left_base(d, "main").await, Some(newest));
        assert_eq!(left_base(d, "missing").await, None);
    }
}
