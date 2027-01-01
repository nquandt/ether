//! What a run changed: it goes to the Git host, or stays until a person asks.

use super::*;

/// The print of a kept change: equal while the change is the same, also when
/// it moved to another commit (no blob IDs and no line numbers).
pub(super) fn kept_print(diff: &str) -> String {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    for l in diff.lines() {
        if !l.starts_with("index ") && !l.starts_with("@@ ") {
            h.update(l);
            h.update("\n");
        }
    }
    data_encoding::HEXLOWER.encode(&h.finalize())
}

/// The changes of a `git diff --numstat`.
pub(super) fn changes_of(stat: &str) -> Changes {
    let mut ch = Changes::default();
    for l in stat.lines().filter(|l| !l.trim().is_empty()) {
        let mut p = l.split('\t');
        let a = p.next().unwrap_or("0").parse().unwrap_or(0);
        let d = p.next().unwrap_or("0").parse().unwrap_or(0);
        let path = p.next().unwrap_or_default().to_string();
        ch.additions += a;
        ch.deletions += d;
        ch.files.push(FileChange {
            path,
            additions: a,
            deletions: d,
        });
    }
    ch
}

/// Puts kept changes on a branch that moved on, in the node's clone (as
/// `putBack` in runner/src/workspace.ts). The answer is what the agent must
/// know: conflicts, or a patch that Git could not merge. With no turn after
/// it (`ship_only`) both are errors.
pub(super) async fn merge_kept(
    ws: &Path,
    folder: &str,
    patch: &str,
    text: &str,
    ship_only: bool,
) -> Result<Option<String>, String> {
    let args = ["apply", "--3way", "--whitespace=nowarn", patch];
    if git(ws, &args).await.is_ok() {
        return Ok(None);
    }
    if ship_only {
        return Err("the branch has moved on, and the kept changes do not fit on it: send a message, so that the agent brings them together".into());
    }
    let open = git(ws, &["diff", "--name-only", "--diff-filter=U"]).await?;
    let open: Vec<String> = open.lines().map(|f| format!("{folder}/{f}")).collect();
    if !open.is_empty() {
        return Ok(Some(format!(
            "(From Ether) The branch has moved on since your last changes. Ether merged them, with conflicts to solve (look for <<<<<<<) in: {}",
            open.join(", ")
        )));
    }
    let to = ".git/kept-changes.patch";
    std::fs::write(ws.join(to), text).map_err(|e| e.to_string())?;
    Ok(Some(format!(
        "(From Ether) The branch has moved on since your last changes, and Git could not put them back. They are not in the work folder: they are the patch {folder}/{to}. Bring them back first."
    )))
}

/// Whether an answer for `folder` is of the repository `r`.
pub(super) fn is_at(run: &Run, r: &RunRepo, folder: &str) -> bool {
    repo_in(run, folder).is_some_and(|x| x.key() == r.key())
}

/// The repository of the run in `folder`. The empty folder is that of a
/// runner which took its stage from an older version: the only one.
pub(super) fn repo_in<'a>(run: &'a Run, folder: &str) -> Option<&'a RunRepo> {
    match folder.is_empty() {
        true => run.repos.first(),
        false => run.repos.iter().find(|r| r.folder == folder),
    }
}

impl Job {
    /// Takes in the change of each repository that is there: the run's diff
    /// object, and the patch of the run's `repos` for the next commit. A
    /// repository that is not there keeps what was saved.
    pub(super) async fn save_changes(&mut self, now: &[CheckpointRepo]) -> Result<Value, String> {
        let before = self.diff.clone();
        let mut set = Vec::new();
        for c in now {
            let Some(r) = repo_in(&self.run, &c.folder) else {
                continue;
            };
            let key = r.key();
            let new = (!c.diff_base.is_empty() || !c.diff_start.is_empty())
                .then(|| diff_entry(r, &c.diff_base, &json!(c.diff_start), &json!(c.start)));
            let changes = changes_of(&c.numstat);
            let mut new_state = json!({"host": r.host, "name": r.name});
            if !changes.files.is_empty() || r.changes.is_some() {
                new_state["changes"] = json!(changes);
                new_state["unpushed"] = json!(!c.diff_start.trim().is_empty());
            }
            if self.run.helper.is_some() {
                new_state["own"] = json!(c.own.as_deref().map(changes_of));
            }
            if new_state.as_object().is_some_and(|s| s.len() > 2) {
                set.push(new_state);
            }
            let at = self.diff.iter().position(|e| diff_key(e) == key);
            match (at, new) {
                (Some(i), Some(e)) => self.diff[i] = e,
                (None, Some(e)) => self.diff.push(e),
                (Some(i), None) => {
                    self.diff.remove(i);
                }
                (None, None) => {}
            }
        }
        if self.diff != before {
            let cmd = diff_cmd(&self.run.id, &self.diff);
            let saved = self.app().spaces.write(&self.space, cmd).await;
            saved.map_err(|e| e.to_string())?;
        }
        Ok(match set.is_empty() {
            true => json!({}),
            false => json!({"repos": {"set": set}}),
        })
    }

    /// The working tree of the stdio path against the base and against the
    /// start, with new files.
    pub(super) async fn diff(&self, ws: &Path) -> Result<CheckpointRepo, String> {
        let repo = self.run.repos.first().ok_or("no repository")?;
        let folder = repo.folder.clone();
        let ws = &ws.join(&folder);
        // The agent can have merged the base into its branch.
        let base = match left_base(ws, repo.base.as_deref().unwrap_or_default()).await {
            Some(sha) => sha,
            None => std::fs::read_to_string(self.work.join("base")).map_err(|e| e.to_string())?,
        };
        let base = base.trim();
        let start = std::fs::read_to_string(self.work.join("start")).map_err(|e| e.to_string())?;
        let start = start.trim();
        git(ws, &["add", "-A"]).await?;
        Ok(CheckpointRepo {
            diff_base: git(ws, &["diff", "--cached", "--binary", base]).await?,
            diff_start: git(ws, &["diff", "--cached", "--binary", start]).await?,
            numstat: git(ws, &["diff", "--cached", "--numstat", base]).await?,
            folder,
            base: Some(base.into()),
            start: Some(start.into()),
            own: None,
        })
    }

    /// Commits the changes, pushes the branch and opens the PR. Each part
    /// checks what exists first, so a replay makes no second PR.
    pub(super) async fn ship(&mut self, g: &RepoGit, ws: &Path) -> Result<(), String> {
        let branch = g.repo.branch.clone().unwrap_or_default();
        let now = self.diff(ws).await?;
        let saved = self.save_changes(std::slice::from_ref(&now)).await?;
        self.commit(None, saved, None).await?;
        let pr = repo_in(&self.run, &now.folder).is_some_and(|r| r.pr.is_some());
        if now.diff_base.trim().is_empty() && !pr {
            return self.settle(Vec::new(), &[]).await;
        }
        let ws = &ws.join(&now.folder);
        let (url, header) = g.ctx.auth(&g.repo.name);
        let msg = self.commit_message_for(g.repo.host, &g.repo.name).await?;
        let status = git(ws, &["status", "--porcelain"]).await?;
        if !status.trim().is_empty() {
            git(
                ws,
                &[
                    "-c",
                    &format!("user.name={}", g.ctx.author.0),
                    "-c",
                    &format!("user.email={}", g.ctx.author.1),
                    "commit",
                    "-q",
                    "-m",
                    &msg,
                ],
            )
            .await?;
        }
        let head = git(ws, &["rev-parse", "HEAD"]).await?.trim().to_string();
        let remote = git(
            ws,
            &[
                "-c",
                &header,
                "ls-remote",
                &url,
                &format!("refs/heads/{branch}"),
            ],
        )
        .await
        .unwrap_or_default();
        let pushed = !remote.starts_with(&head);
        if pushed {
            git(
                ws,
                &[
                    "-c",
                    &header,
                    "push",
                    "-q",
                    &url,
                    &format!("HEAD:refs/heads/{branch}"),
                ],
            )
            .await?;
        }
        let base = std::fs::read_to_string(self.work.join("base")).map_err(|e| e.to_string())?;
        let range = format!("{}..HEAD", base.trim());
        let commits = git(ws, &["rev-list", "--count", &range]).await?;
        let one = Pushed {
            git: g,
            head,
            pushed,
            commits: commits.trim().parse().ok(),
        };
        self.shipped(vec![one], &[]).await
    }

    /// Whether the changes stay in the thread at the end of this message: as
    /// the agent chose. With no choice, a message that changed nothing leaves
    /// kept changes as they are; else the project's default counts. `now`:
    /// what is in the work folder.
    pub(super) fn keeps(&self, now: &[CheckpointRepo]) -> bool {
        match &self.run.end_choice {
            Some(c) => c.what == WhenDone::Keep,
            None => self.when_done == WhenDone::Keep || self.only_kept(now),
        }
    }

    /// Whether the work folder has only the changes that an earlier message
    /// kept, and all of them.
    pub(super) fn only_kept(&self, now: &[CheckpointRepo]) -> bool {
        self.run.kept.is_some()
            && self.run.repos.iter().all(|r| {
                match now.iter().find(|c| is_at(&self.run, r, &c.folder)) {
                    Some(c) if r.kept => r.kept_print == Some(kept_print(&c.diff_start)),
                    Some(c) => c.diff_start.trim().is_empty(),
                    None => true,
                }
            })
    }

    /// The end of a message that keeps its changes: no push, no PR, in no
    /// repository. The next message, or [`open_pr`], goes on from the saved
    /// changes. `now`: what is in the work folder; a repository that is not
    /// there stays as it was.
    pub(super) async fn keep(&mut self, now: &[CheckpointRepo]) -> Result<(), String> {
        let same = self.only_kept(now);
        let saved = self.save_changes(now).await?;
        self.commit(None, saved, None).await?;
        let (mut set, mut prs, mut any) = (Vec::new(), Vec::new(), false);
        for r in &self.run.repos {
            // Against the start: what the branch on the host does not have.
            let kept = match now.iter().find(|c| is_at(&self.run, r, &c.folder)) {
                Some(c) => !c.diff_start.trim().is_empty(),
                None => r.kept,
            };
            any |= kept;
            if kept && let Some(pr) = r.open_pr() {
                prs.push(match self.run.repos.len() {
                    1 => format!("PR #{}", pr.number),
                    _ => format!("PR #{} in {}", pr.number, r.name),
                });
            }
            let print = match now.iter().find(|c| is_at(&self.run, r, &c.folder)) {
                Some(c) if kept => Some(kept_print(&c.diff_start)),
                Some(_) => None,
                None => r.kept_print.clone(),
            };
            if kept != r.kept || print != r.kept_print {
                set.push(
                    json!({"host": r.host, "name": r.name, "kept": kept, "kept_print": print}),
                );
            }
        }
        let mut patch = json!({"kept": null});
        if !set.is_empty() {
            patch["repos"] = json!({"set": set});
        }
        if !any {
            if self.run.kept.is_some() || !set.is_empty() {
                self.commit(None, patch, None).await?;
            }
            return Ok(());
        }
        // A message that changed nothing keeps them for the earlier reason.
        let reason = match &self.run.end_choice {
            Some(c) => c.reason.clone(),
            None if same => self.run.kept.as_ref().and_then(|k| k.reason.clone()),
            None => None,
        };
        patch["kept"] = json!(KeptChanges {
            reason: reason.clone()
        });
        let title = match prs.is_empty() {
            true => "Kept the changes: no push, no PR".into(),
            false => format!("Kept the changes: no push to {}", prs.join(", ")),
        };
        self.commit(Some((StepKind::Note, title, reason)), patch, None)
            .await
    }

    /// The end of a message that ships: no change waits any more, except in
    /// the repositories `stay` (by key), whose changes no push took. In one
    /// commit with `effects`.
    pub(super) async fn settle(
        &mut self,
        effects: Vec<ether_data::model::NewEffect>,
        stay: &[String],
    ) -> Result<(), String> {
        let kept = || self.run.repos.iter().filter(|r| r.kept);
        let set: Vec<Value> = kept()
            .filter(|r| !stay.contains(&r.key()))
            .map(|r| json!({"host": r.host, "name": r.name, "kept": false}))
            .collect();
        let mut patch = json!({});
        if self.run.kept.is_some() && set.len() == kept().count() {
            patch["kept"] = Value::Null;
        }
        if !set.is_empty() {
            patch["repos"] = json!({"set": set});
        }
        if effects.is_empty() && patch == json!({}) {
            return Ok(());
        }
        self.commit_with(None, patch, None, effects).await
    }

    /// The commit message of the run's changes: the agent's PR title when
    /// set for this repository, otherwise the thread's title.
    pub(super) async fn commit_message_for(
        &self,
        host: GitHost,
        repo: &str,
    ) -> Result<String, String> {
        let thread = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .map_err(|e| e.to_string())?;
        let title = self
            .app()
            .spaces
            .get::<PrDescription>(
                &self.space,
                &ether_data::effects::pr_description_id(&self.run.thread, host, repo),
            )
            .await
            .map_err(|e| e.to_string())?
            .map(|d| d.title)
            .or_else(|| thread.map(|t| t.title))
            .unwrap_or_else(|| "Changes from Ether".into());
        Ok(format!(
            "{title}\n\nRun {} by {} in Ether.",
            self.run.id, self.run.worker
        ))
    }

    async fn commit_messages(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
        let mut messages = std::collections::BTreeMap::new();
        for repo in &self.run.repos {
            messages.insert(
                repo.folder.clone(),
                self.commit_message_for(repo.host, &repo.name).await?,
            );
        }
        Ok(messages)
    }

    /// Ship through the runner: it commits and pushes the run branch of each
    /// repository through the Git route; then the same PR effects as a
    /// node-side push. A push that fails does not take the others back: they
    /// get their PRs, and then the run fails with the names of the ones that
    /// were not pushed. Their work is in the checkpoint, so a retry pushes it.
    pub(super) async fn ship_remote(
        &mut self,
        gits: &[RepoGit],
        r: &mut Remote,
    ) -> Result<(), String> {
        let now = r.changes();
        let saved = self.save_changes(&now).await?;
        self.commit(None, saved, None).await?;
        let changed: Vec<String> = match now.is_empty() && self.run.ship_only {
            // With no turn there is no checkpoint: the changes are the saved
            // ones.
            true => self
                .diff
                .iter()
                .filter(|e| !e["text"].as_str().unwrap_or_default().trim().is_empty())
                .map(diff_key)
                .collect(),
            false => now
                .iter()
                .filter(|c| !c.diff_base.trim().is_empty())
                .filter_map(|c| repo_in(&self.run, &c.folder).map(RunRepo::key))
                .collect(),
        };
        if changed.is_empty() && !self.run.repos.iter().any(|r| r.pr.is_some()) {
            let stay: Vec<String> = self
                .run
                .repos
                .iter()
                .filter(|r| {
                    !self.run.ship_only && !now.iter().any(|c| is_at(&self.run, r, &c.folder))
                })
                .map(RunRepo::key)
                .collect();
            return self.settle(Vec::new(), &stay).await;
        }
        let several = self.run.repos.len() > 1;
        let messages = self.commit_messages().await?;
        let default_message = messages.values().next().cloned().unwrap_or_else(|| {
            format!(
                "Changes from Ether\n\nRun {} by {} in Ether.",
                self.run.id, self.run.worker
            )
        });
        let mut failed: Vec<(String, String)> = Vec::new();
        let mut kept_out = Vec::new();
        let mut done = Vec::new();
        // The kept changes that no push takes now stay kept.
        let mut stay: Vec<String> = self.run.repos.iter().map(RunRepo::key).collect();
        for s in r.ship(&default_message, &messages).await? {
            let Some(repo) = repo_in(&self.run, &s.folder).cloned() else {
                continue;
            };
            kept_out.extend(s.kept_out.iter().map(|f| match several {
                true => format!("{}/{f}", repo.folder),
                false => f.clone(),
            }));
            if let Some(e) = s.error {
                failed.push((repo.name, e));
                continue;
            }
            stay.retain(|k| *k != repo.key());
            // One with no change gets nothing.
            if !changed.contains(&repo.key()) && repo.pr.is_none() {
                continue;
            }
            let Some(git) = gits.iter().find(|g| g.repo.key() == repo.key()) else {
                continue;
            };
            match s.head.filter(|h| !h.is_empty()) {
                Some(head) => done.push(Pushed {
                    git,
                    head,
                    pushed: s.pushed,
                    commits: s.commits,
                }),
                None => {
                    stay.push(repo.key());
                    failed.push((repo.name, "the runner shipped no commit".into()));
                }
            }
        }
        if self.run.ship_only {
            // Asked for its PR, and Ether could not reach it.
            for r in self.run.repos.iter().filter(|r| r.kept) {
                if stay.contains(&r.key()) && !failed.iter().any(|(n, _)| *n == r.name) {
                    failed.push((r.name.clone(), "Ether could not clone it".into()));
                }
            }
        }
        if !kept_out.is_empty() {
            self.commit(
                Some((
                    StepKind::Note,
                    "Kept secret files out of the commit".into(),
                    Some(kept_out.join("\n")),
                )),
                json!({}),
                None,
            )
            .await?;
        }
        self.shipped(done, &stay).await?;
        if failed.is_empty() {
            return Ok(());
        }
        if !several {
            return Err(failed.remove(0).1);
        }
        for (name, why) in &failed {
            let step = (
                StepKind::Error,
                format!("Could not push to {name}"),
                Some(why.clone()),
            );
            self.commit(Some(step), json!({}), None).await?;
        }
        Err(format!("the push failed:\n{}", lines(&failed)))
    }

    /// After the pushes: a push step for each repository, and its PR (opened
    /// or commented on) through the outbox. `stay`: see [`Job::settle`].
    pub(super) async fn shipped(
        &mut self,
        done: Vec<Pushed<'_>>,
        stay: &[String],
    ) -> Result<(), String> {
        let thread = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .map_err(|e| e.to_string())?;
        let title = thread
            .as_ref()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Changes from Ether".into());
        let team = self
            .app()
            .deployment()
            .await
            .ok()
            .flatten()
            .map(|d| d.team_space);
        let now = now_ms();
        let space = self.space.clone();
        let several = self.run.repos.len() > 1;
        // The PRs are outside effects: the leader of the space opens each (or
        // finds the one that an earlier try opened). They go into the outbox
        // in one commit after the last push: the first PR that opens must
        // know of the others. A stop before that commit loses nothing: the
        // next try finds the branches pushed and comes here again.
        let mut open = Vec::new();
        for Pushed {
            git,
            head,
            pushed,
            commits,
        } in done
        {
            let (host, repo) = (git.repo.host, git.repo.name.clone());
            let branch = git.repo.branch.clone().unwrap_or_default();
            let of = |what: String, to: &str| match several {
                true => format!("{what} {to} {repo}"),
                false => what,
            };
            let pr_open = self
                .run
                .repos
                .iter()
                .find(|r| r.key() == git.repo.key())
                .and_then(|r| r.open_pr().cloned())
                .or_else(|| {
                    thread
                        .as_ref()?
                        .prs
                        .iter()
                        .find(|pr| {
                            pr.host == host
                                && pr.repo.eq_ignore_ascii_case(&repo)
                                && pr.branch == branch
                                && pr.state == "open"
                        })
                        .cloned()
                })
                .map(|mut pr| {
                    if let Some(current) = thread.as_ref().and_then(|thread| {
                        thread.prs.iter().find(|current| {
                            current.host == pr.host
                                && current.repo.eq_ignore_ascii_case(&pr.repo)
                                && current.number == pr.number
                                && current.branch == pr.branch
                        })
                    }) {
                        pr.title.clone_from(&current.title);
                    }
                    pr
                });
            let description = self
                .app()
                .spaces
                .get::<PrDescription>(
                    &self.space,
                    &ether_data::effects::pr_description_id(&self.run.thread, host, &repo),
                )
                .await
                .map_err(|e| e.to_string())?;
            let pr_title = description
                .as_ref()
                .map(|d| d.title.clone())
                .unwrap_or_else(|| title.clone());
            let pr_text = description
                .as_ref()
                .map(|d| d.text.clone())
                .unwrap_or_else(|| title.clone());
            let mut effects = Vec::new();
            match &pr_open {
                Some(pr) => {
                    if pushed {
                        let c = ether_data::effects::AddComment {
                            host,
                            acts_as: self.run.acts_as.clone(),
                            repo: repo.clone(),
                            on: ether_data::effects::CommentOn::Pr { number: pr.number },
                            body: format!(
                                "{} pushed `{}` to this PR (run `{}`).",
                                self.run.worker,
                                head.chars().take(12).collect::<String>(),
                                self.run.id
                            ),
                        };
                        effects.push(ether_data::effects::comment(
                            &c,
                            &space,
                            format!("pr:{repo}:{branch}"),
                            &head,
                            now,
                        ));
                    }
                    if let Some(description) = &description {
                        let p = ether_data::effects::UpdatePr {
                            host,
                            acts_as: self.run.acts_as.clone(),
                            repo: repo.clone(),
                            branch: branch.clone(),
                            number: pr.number,
                            thread: self.run.thread.clone(),
                            run: self.run.id.clone(),
                            title: description.title.clone(),
                            text: description.text.clone(),
                            chosen: description.updated,
                        };
                        effects.push(ether_data::effects::update_pr(&p, &space, now));
                    }
                }
                None => {
                    let body = format!(
                        "{pr_text}\n\n---\n{}",
                        ether_data::effects::pr_footer(&self.run.worker, &self.run.id)
                    );
                    let p = ether_data::effects::OpenPr {
                        host,
                        acts_as: self.run.acts_as.clone(),
                        repo: repo.clone(),
                        branch: branch.clone(),
                        base: git.repo.base.clone().unwrap_or_else(|| "main".into()),
                        title: pr_title,
                        body,
                        run: self.run.id.clone(),
                        thread: self.run.thread.clone(),
                        worker: self.run.worker.clone(),
                        project: self.run.project.clone(),
                        agent: agent_of(&self.run),
                        person: thread.as_ref().and_then(Thread::person),
                        team: team.clone(),
                        work_item: thread.as_ref().and_then(|t| t.work_item.clone()),
                        source: thread.as_ref().and_then(|t| t.source.clone()),
                    };
                    open.push(ether_data::effects::open_pr(&p, &space, now));
                }
            }
            if pushed {
                let step = (
                    StepKind::Push,
                    of(format!("Pushed {branch}"), "to"),
                    Some(head.clone()),
                );
                let mut now = json!({"kept": false, "unpushed": false});
                if let Some(n) = commits {
                    now["commits"] = json!(n);
                }
                let patch = one_repo(host, &repo, now);
                self.commit_with(Some(step), patch, None, effects).await?;
            }
            // With several repositories, only the ones that got something.
            if let Some(mut pr) = pr_open
                && (pushed || !several || pr.head.as_ref() != Some(&head))
            {
                pr.head = Some(head);
                pr.outside_push = false;
                let step = (
                    StepKind::Pr,
                    of(format!("Updated PR #{}", pr.number), "in"),
                    Some(pr.url.clone()),
                );
                self.commit(Some(step), one_repo(host, &repo, json!({"pr": pr})), None)
                    .await?;
                self.thread_patch(one_pr(&pr)).await;
            }
        }
        self.settle(open, stay).await?;
        self.app().wake_outbox.notify_one();
        Ok(())
    }
}
