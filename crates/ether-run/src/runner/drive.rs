//! A turn of a run: what the harness says, what the person answers, and what it
//! costs.

use super::*;

async fn prompt_messages(app: &Core, space: &str, thread: &str) -> Result<Vec<Message>, String> {
    app.spaces
        .every::<Message>(space, Some(thread))
        .await
        .map_err(|e| e.to_string())
}

/// A second question or wait while one is open.
pub(super) const ONE_WAIT: &str = "one question or wait at a time: this message has another one open, so call it again after that";

/// What a tool call says about the end of the message (`remote::end_tools`).
pub(super) fn end_choice(tool: &str, args: &Value) -> Option<EndChoice> {
    let what = match tool {
        "keep_changes" => WhenDone::Keep,
        "open_pr" => WhenDone::OpenPr,
        _ => return None,
    };
    let reason = args["reason"]
        .as_str()
        .map(|r| r.trim().chars().take(500).collect::<String>())
        .filter(|r| !r.is_empty());
    Some(EndChoice { what, reason })
}

impl Job {
    /// A resumed run that waits on a question: take the answer, then save it
    /// in the session as the result of the question, in the same commit as
    /// the answer step. Pi then goes on from that point, as the first node's
    /// Pi would have. With no answer yet the run parks (it holds no slot
    /// while it waits). Some(end) when the run ends first.
    pub(super) async fn wait_for_answer(
        &mut self,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<End>, String> {
        let app = self.r.app.clone();
        if *lost.borrow() {
            return Ok(Some(End::Fenced));
        }
        if *self.stop.borrow() {
            return Ok(Some(End::Handover));
        }
        let Some(cur) = app
            .spaces
            .get::<Run>(&self.space, &self.run.id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(Some(End::Stopped));
        };
        if cur.lease_epoch != self.epoch {
            return Ok(Some(End::Fenced));
        }
        if cur.stop_requested {
            return Ok(Some(End::Stopped));
        }
        // No answer yet: no need to hold a slot for it. Park; the answer
        // brings the run back. A wait for helpers has its answer in the
        // store too.
        let wait = match &cur.waits_on {
            Some(_) => match ether_helpers::wait_end(&app, &cur).await {
                Ok(Some(end)) => Some(end),
                Ok(None) => return Ok(Some(End::Parked)),
                Err(e) => return Err(e.to_string()),
            },
            None => None,
        };
        let answer = match (&wait, cur.answer.clone()) {
            (Some(w), _) => w.text.clone(),
            (None, Some(a)) => a,
            (None, None) => return Ok(Some(End::Parked)),
        };
        let st = app
            .spaces
            .query(
                &self.space,
                Query::Get {
                    kind: "runstate".into(),
                    id: self.run.id.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let session = st["session"]
            .as_str()
            .and_then(|s| ether_sandbox::harness::with_answer(s, &answer));
        if session.is_none() {
            // No open question in the session: give the answer as a message.
            self.note = Some(match &wait {
                Some(_) => format!("Your wait for subagents is over.\n\n{answer}"),
                None => format!("The answer to your question: {answer}"),
            });
        }
        let (step, mut patch) = self.answered(&answer, wait.as_ref());
        patch["activity"] = json!("Setting up");
        self.commit(
            Some(step),
            patch,
            // The files stay those of the session.
            session.map(|s| {
                let mut st = st.clone();
                st["session"] = json!(s);
                st
            }),
        )
        .await?;
        self.heard(&cur, wait.as_ref()).await;
        self.thread_patch(json!({"state": ThreadState::Running}))
            .await;
        Ok(None)
    }

    /// The agent has the answer of its wait. If this write fails, it hears
    /// the same report once more.
    pub(super) async fn heard(&self, run: &Run, wait: Option<&ether_helpers::WaitEnd>) {
        if let (Some(w), Some(call)) = (wait, &run.ui_request) {
            let done = ether_helpers::heard(&self.r.app, &self.space, call, &w.told).await;
            if let Err(e) = done {
                ether_data::log::log_line(&format!("[{}] the wait has no mark: {e}", run.id));
            }
        }
    }

    /// Whether the run waits on a question or for helpers.
    pub(super) fn waits_now(&self) -> bool {
        self.run.state == RunState::NeedsInput && self.run.ui_request.is_some()
    }

    /// The activity of a run that waits.
    pub(super) fn waiting_activity(&self) -> String {
        match &self.run.waits_on {
            Some(w) => ether_helpers::waits_for(w.helpers.len()),
            None if self.run.helper.is_some() => "Waits for an answer".into(),
            None => "Waiting for you".into(),
        }
    }

    /// The step and the change of the run when it goes on after a question,
    /// or after a wait for helpers (`wait`).
    pub(super) fn answered(
        &mut self,
        answer: &str,
        wait: Option<&ether_helpers::WaitEnd>,
    ) -> ((StepKind, String, Option<String>), Value) {
        let step = match (wait, &self.run.waits_on) {
            (Some(_), Some(w)) => {
                let title = ether_helpers::waited_for(w.helpers.len());
                let detail = match answer.len() > 4000 {
                    true => format!("{}\n…", &answer[..floor(answer, 4000)]),
                    false => answer.to_string(),
                };
                (StepKind::Tool, title, Some(detail))
            }
            _ if self.run.helper.is_some() => {
                let title = "The agent that started it answered".to_string();
                (StepKind::Answer, title, Some(answer.to_string()))
            }
            _ => (StepKind::Answer, format!("You answered: {answer}"), None),
        };
        self.run.seen_message = match wait {
            // A message that is not in the answer comes with the next prompt
            // or as a steer.
            Some(w) => w.seen.unwrap_or(self.run.seen_message),
            None => now_ms(),
        };
        let patch = json!({"answer": null, "ui_request": null, "question": null, "waits_on": null,
            "state": RunState::Running, "activity": "Working", "seen_message": self.run.seen_message});
        (step, patch)
    }

    /// The prompt. With a saved Pi session: the messages that the session
    /// did not see yet. With no session (a first run, or a retry before the
    /// first commit): the whole thread. See [`prompt_text`].
    pub(super) async fn prompt(
        &mut self,
        resumed: bool,
        has_session: bool,
    ) -> Result<String, String> {
        let msgs = prompt_messages(self.app(), &self.space, &self.run.thread).await?;
        let seen = if has_session {
            self.run.seen_message
        } else {
            0
        };
        self.run.seen_message = msgs.last().map(|m| m.created).unwrap_or(0);
        let note = self.note.take();
        Ok(prompt_text(&msgs, seen, has_session, resumed, note))
    }

    pub(super) async fn drive(
        &mut self,
        pi: &mut Harness,
        ws: &Path,
        resumed: bool,
        has_session: bool,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<End, String> {
        if self.waits_now() {
            // A reattached run that waits: its harness has the turn already,
            // and a message of the person since then belongs to the wait.
            self.idle_since = Some(tokio::time::Instant::now());
            self.r.idle_runs.start(&self.run.id);
        } else {
            let prompt = self.prompt(resumed, has_session).await?;
            let seen = self.run.seen_message;
            // The runner takes the turn once its sandbox is ready.
            let activity = match self.starting() {
                true => "Starting the sandbox",
                false => "Thinking",
            };
            self.commit(
                None,
                json!({"seen_message": seen, "activity": activity}),
                None,
            )
            .await?;
            pi.send(json!({"id": "p1", "type": "prompt", "message": prompt}))
                .await
                .map_err(|e| e.to_string())?;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut text_now = String::new();
        // The end event of a tool has no arguments: keep them from the start.
        let mut tool_args: std::collections::HashMap<String, Value> = Default::default();
        let mut stop = self.stop.clone();
        loop {
            tokio::select! {
                _ = lost.changed() => return Ok(End::Fenced),
                _ = async { stop.wait_for(|s| *s).await.is_ok() } => return Ok(End::Handover),
                _ = tick.tick() => {
                    if let Some(end) = self.check(pi).await? {
                        return Ok(end);
                    }
                }
                ev = pi.next() => {
                    let Some(ev) = ev else {
                        // Let the stderr reader take in the last lines.
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        return Err(self.run.model_error.clone().unwrap_or_else(|| pi.exit_reason()));
                    };
                    let what = ev["type"].as_str().unwrap_or_default();
                    if !matches!(what, "runner_setup" | "runner_connected")
                        && let Some(mut patch) = self.start_ready()
                    {
                        // A runner of an older version does not say it.
                        patch["activity"] = json!("Thinking");
                        self.commit(None, patch, None).await?;
                    }
                    match what {
                        "runner_connected" => {
                            let patch = self.start_step(StartWhat::Connect, StartState::Done, "Connected", None);
                            self.commit(None, patch, None).await?;
                        }
                        "response" if ev["success"] == false => {
                            return Err(format!("Pi refused {}: {}", ev["command"], ev["error"]));
                        }
                        "runner_setup" => self.on_setup(&ev).await?,
                        "message_update" => {
                            if ev["assistantMessageEvent"]["type"] == "text_delta" {
                                text_now.push_str(ev["assistantMessageEvent"]["delta"].as_str().unwrap_or_default());
                            }
                        }
                        "message_end" if ev["message"]["role"] == "assistant" => {
                            text_now.clear();
                            let msg = &ev["message"];
                            if msg["stopReason"] == "error" {
                                let e = msg["errorMessage"].as_str().unwrap_or("the model call failed");
                                if run_tokens::gave_up(&self.token) {
                                    self.no_retry = true;
                                    return Err(e.into());
                                }
                                // The harness may try it again by itself.
                                let patch = json!({"activity": "Trying the model again", "model_error": e});
                                self.commit(None, patch, None).await?;
                                continue;
                            }
                            self.on_assistant(&ev["message"], pi).await?;
                        }
                        "tool_execution_start" => {
                            let id = ev["toolCallId"].as_str().unwrap_or_default().to_string();
                            tool_args.insert(id, ev["args"].clone());
                            self.during = ev["args"]["command"].as_str().map(short_command);
                            let title = tool_title(&ev["toolName"], &ev["args"], false);
                            if !self.waits_now() {
                                self.commit(None, json!({"activity": title}), None).await?;
                            }
                        }
                        "tool_execution_end" => {
                            let mut ev = ev;
                            if let Some(a) = tool_args.remove(ev["toolCallId"].as_str().unwrap_or_default())
                                && ev["args"].is_null() {
                                    ev["args"] = a;
                                }
                            self.during = None;
                            self.on_quiet(&ev["toolCallId"], None, None).await?;
                            self.on_tool(&ev, pi, ws).await?;
                        }
                        "tool_quiet" => {
                            let id = &ev["toolCallId"];
                            let args = tool_args.get(id.as_str().unwrap_or_default());
                            let command = args.and_then(|a| a["command"].as_str());
                            self.on_quiet(id, ev["quiet_ms"].as_u64(), command).await?;
                        }
                        "extension_ui_request" => {
                            self.on_ui(&ev, pi).await?;
                        }
                        "ether_tool_call" => self.on_helper_tool(&ev, pi).await?,
                        "agent_settled" => {
                            if let Some(e) = self.run.model_error.clone().filter(|_| ev["aborted"] != true) {
                                return Err(e);
                            }
                            // The agent ended before it read them: the next
                            // run does (see `read_late`).
                            if let Some(n) = ev["steers"].as_u64()
                                && let Some(seen) = self.steers.get(n as usize).copied()
                            {
                                self.run.seen_message = seen;
                                self.commit(None, json!({"seen_message": seen}), None).await?;
                            }
                            return Ok(if ev["aborted"] == true { End::Stopped } else { End::Done });
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// The command of the tool call `id` gives no output for `ms`. None: it
    /// gives output again, or it ended.
    pub(super) async fn on_quiet(
        &mut self,
        id: &Value,
        ms: Option<u64>,
        command: Option<&str>,
    ) -> Result<(), String> {
        let id = id.as_str().unwrap_or_default();
        let Some(ms) = ms else {
            if self.run.quiet.as_ref().is_some_and(|q| q.call == id) {
                self.commit(None, json!({"quiet": null}), None).await?;
            }
            return Ok(());
        };
        // A node that took the run over did not see the start of the command:
        // its text has it.
        let activity = self.run.activity.as_deref().unwrap_or_default();
        let command = match command {
            Some(c) => short_command(c),
            None => activity.split('`').nth(1).unwrap_or("a command").into(),
        };
        let now = now_ms();
        let quiet = QuietCommand {
            call: id.into(),
            command,
            since: now.saturating_sub(ms),
        };
        let mut more = Vec::new();
        if !self.told_quiet.contains(id)
            && let Some(person) = self.who_waits().await?
        {
            let n = Notice::of_quiet(&self.run, person, id, now);
            more.push(ether_data::model::put_cmd(&n));
        }
        self.commit_and(None, json!({"quiet": quiet}), None, Vec::new(), more)
            .await?;
        self.told_quiet.insert(id.into());
        Ok(())
    }

    /// The person who waits for the run: the one whose message started it,
    /// else the one of the thread. None when the project itself started it,
    /// and for a helper: its parent hears of it (see [`ether_helpers`]).
    pub(super) async fn who_waits(&self) -> Result<Option<String>, String> {
        if let Some(p) = &self.run.starter {
            return Ok(Some(p.clone()));
        }
        if self.run.helper.is_some() {
            return Ok(None);
        }
        let id = &self.run.thread;
        let t = self.app().spaces.get::<Thread>(&self.space, id).await;
        Ok(t.map_err(|e| e.to_string())?.and_then(|t| t.person()))
    }

    /// A step of the runner's own setup (the project's tools): what it does
    /// now, or a line in the thread's setup steps when it ended.
    pub(super) async fn on_setup(&mut self, ev: &Value) -> Result<(), String> {
        // The text comes from the sandbox: not more than a step needs.
        let cut = |k: &str, n: usize| {
            ev[k]
                .as_str()
                .map(|s| s.chars().take(n).collect::<String>())
        };
        if ev["what"] == ether_data::start_steps::READY {
            let mut patch = self.start_ready().unwrap_or_else(|| json!({}));
            patch["activity"] = json!("Thinking");
            return self.commit(None, patch, None).await;
        }
        let title = cut("title", 200).unwrap_or_default();
        let what = ether_data::start_steps::what_of(ev["what"].as_str());
        let state = match ev["state"].as_str() {
            Some("running") => StartState::Running,
            Some("failed") => StartState::Failed,
            _ => StartState::Done,
        };
        let mut patch = self.start_step(what, state, &title, cut("detail", 4000));
        if state == StartState::Running {
            patch["activity"] = json!(title);
            return self.commit(None, patch, None).await;
        }
        // The "Set up" step says it, or the end of the run does.
        if what == StartWhat::Clone {
            return self.commit(None, patch, None).await;
        }
        // A failed setup does not end the run; the thread shows it as an error.
        let kind = if ev["state"] == "failed" {
            StepKind::Error
        } else {
            StepKind::Setup
        };
        if what == StartWhat::Command {
            self.command = self.setup.as_ref().map(|s| s.command.clone());
        }
        if !self.starting() {
            patch["activity"] = json!("Thinking");
        }
        self.commit(Some((kind, title, cut("detail", 4000))), patch, None)
            .await
    }

    /// Each second: a stop, an answer, a steer message, the kill switch.
    pub(super) async fn check(&mut self, pi: &mut Harness) -> Result<Option<End>, String> {
        let app = self.r.app.clone();
        let Some(cur) = app
            .spaces
            .get::<Run>(&self.space, &self.run.id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(Some(End::Stopped));
        };
        if cur.lease_epoch != self.epoch {
            return Ok(Some(End::Fenced));
        }
        if cur.stop_requested {
            let _ = pi.send(json!({"type": "abort"})).await;
            return Ok(Some(End::Stopped));
        }
        if let Some(a) = &self.agent {
            let team = a.space.clone();
            if let Ok(Some(now)) = app.spaces.get::<Agent>(&team, &a.id).await
                && now.stopped
            {
                let _ = pi.send(json!({"type": "abort"})).await;
                return Ok(Some(End::Stopped));
            }
        }
        let waits = run_tokens::waits(&self.token);
        if waits != self.waits {
            self.waits = waits;
            let activity = match waits {
                Some(Limit::Rate) => "Waiting for the model's rate limit",
                Some(Limit::Busy) => "Waiting for the model: it has no capacity",
                None => "Thinking",
            };
            self.commit(None, json!({"activity": activity}), None)
                .await?;
        }
        let wait = match self.waits_now() {
            true => ether_helpers::wait_end(&app, &cur)
                .await
                .map_err(|e| e.to_string())?,
            false => None,
        };
        let answer = match &wait {
            Some(w) => Some(w.text.clone()),
            None => cur.answer.clone().filter(|_| cur.waits_on.is_none()),
        };
        if let (Some(answer), Some(req)) = (answer, cur.ui_request.clone()) {
            pi.send(json!({"type": "extension_ui_response", "id": req, "value": answer}))
                .await
                .map_err(|e| e.to_string())?;
            self.idle_since = None;
            self.r.idle_runs.end(&self.run.id);
            let (step, patch) = self.answered(&answer, wait.as_ref());
            self.commit(Some(step), patch, None).await?;
            self.heard(&cur, wait.as_ref()).await;
            self.thread_patch(json!({"state": ThreadState::Running}))
                .await;
            return Ok(None);
        }
        // Waiting on a question past the idle window: park.
        if let Some(since) = self.idle_since
            && park_due(since, self.r.idle, self.r.idle_runs.asked(&self.run.id))
        {
            return Ok(Some(End::Parked));
        }
        // Steer with new messages.
        if cur.state == RunState::Running {
            let msgs = app
                .spaces
                .every_q::<Message>(
                    &self.space,
                    Query::List {
                        kind: "message".into(),
                        parent: Some(self.run.thread.clone()),
                        after: Some(self.run.seen_message as i64),
                        after_id: None,
                        limit: Some(50),
                        desc: false,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            let new: Vec<_> = msgs
                .iter()
                .filter(|m| m.author == AuthorKind::Person)
                .collect();
            let before = self.run.seen_message;
            if let Some(last) = msgs.last() {
                self.run.seen_message = last.created;
            }
            if !new.is_empty() {
                self.steers.push(before);
                let text = new
                    .iter()
                    .map(|m| m.body.clone())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                pi.send(json!({"type": "steer", "message": text}))
                    .await
                    .map_err(|e| e.to_string())?;
                let seen = self.run.seen_message;
                self.commit(
                    Some((StepKind::Steer, "You steered the run".into(), Some(text))),
                    json!({"seen_message": seen}),
                    None,
                )
                .await?;
            }
        }
        Ok(None)
    }

    pub(super) async fn on_assistant(&mut self, msg: &Value, pi: &Harness) -> Result<(), String> {
        let text: String = msg["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|c| c["type"] == "text")
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let usage = &msg["usage"];
        let cost = usage["cost"]["total"].as_f64().unwrap_or(0.0);
        let tokens = usage["totalTokens"].as_u64().unwrap_or(0);
        let (cents, mut patch) = self.book(Some((tokens, cost)));
        patch["model_error"] = Value::Null;
        let plan = plan_of(&text);
        if !plan.is_empty() {
            patch["plan"] = json!(plan);
        }
        let title = if text.trim().is_empty() {
            "Model call".to_string()
        } else {
            title_of(&text)
        };
        self.commit(
            Some((
                StepKind::Model,
                title,
                (!text.trim().is_empty()).then(|| text.clone()),
            )),
            patch,
            pi.state(),
        )
        .await?;
        if !text.trim().is_empty() {
            let (id, name) = (self.worker_id(), self.run.worker.clone());
            self.app()
                .add_message(
                    &self.space,
                    &self.run.thread,
                    AuthorKind::Agent,
                    &id,
                    &name,
                    &text,
                    None,
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        if cents > 0 {
            self.spend(cents).await?;
        }
        Ok(())
    }

    /// What the model calls used since the last booking: the cents, and the
    /// change to the run. `report` is what the runner says of its message.
    pub(super) fn book(&self, report: Option<(u64, f64)>) -> (i64, Value) {
        let Some(m) = &self.meter else {
            return (0, json!({}));
        };
        let b = m.book(self.run.tokens, self.run.counted, report);
        let patch = json!({
            "tokens": self.run.tokens.saturating_add(b.tokens),
            "spent_cents": self.run.spent_cents.saturating_add(b.cents),
            "counted": b.counted,
        });
        (b.cents, patch)
    }

    pub(super) async fn book_rest(&mut self) {
        let (cents, patch) = self.book(None);
        if patch["counted"] == json!(self.run.counted) || patch["tokens"] == self.run.tokens {
            return;
        }
        if let Err(e) = self.commit(None, patch, None).await {
            eprintln!(
                "[{}] the last model calls were not booked: {e}",
                self.run.id
            );
            return;
        }
        if cents > 0
            && let Err(e) = self.spend(cents).await
        {
            eprintln!("[{}] the budget has not the last calls: {e}", self.run.id);
        }
    }

    pub(super) fn worker_id(&self) -> String {
        match &self.run.acts_as {
            ActsAs::Agent { agent } => agent.clone(),
            ActsAs::Owner { .. } => "assistant".into(),
        }
    }

    pub(super) async fn spend(&mut self, cents: i64) -> Result<(), String> {
        let Some(a) = self.agent.clone() else {
            return Ok(());
        };
        let app = self.r.app.clone();
        let month = month_of(now_ms());
        if a.month != month {
            let _ = app
                .spaces
                .patch::<Agent>(&a.space, &a.id, json!({"month": month, "spent_cents": 0}))
                .await;
        }
        let spent = app
            .spaces
            .write(
                &a.space,
                Cmd::Spend {
                    agent: a.id.clone(),
                    cents,
                },
            )
            .await
            .map_err(|e| e.to_string())?
            .as_i64()
            .unwrap_or(0);
        let fresh = app
            .spaces
            .get::<Agent>(&a.space, &a.id)
            .await
            .map_err(|e| e.to_string())?;
        let Some(fresh) = fresh else { return Ok(()) };
        if spent * 100 >= fresh.budget_cents * 100 {
            let _ = app
                .spaces
                .patch::<Agent>(&a.space, &a.id, json!({"stopped": true}))
                .await;
            // The owners get an Inbox item (see `ether-problems`).
            app.refusals.wake();
        } else if spent * 100 >= fresh.budget_cents * 80 && fresh.warned.as_deref() != Some(&month)
        {
            let _ = app
                .spaces
                .patch::<Agent>(&a.space, &a.id, json!({"warned": month}))
                .await;
            let _ = app.inbox(budget_item(&fresh, &self.run, &month)).await;
        }
        self.agent = Some(fresh);
        Ok(())
    }

    pub(super) async fn on_tool(
        &mut self,
        ev: &Value,
        pi: &Harness,
        ws: &Path,
    ) -> Result<(), String> {
        let name = ev["toolName"].as_str().unwrap_or("tool");
        let canonical = ether_api::helpers::canonical(name).unwrap_or(name);
        // Their steps come with the answer.
        if name == "ask_person" || canonical == ether_api::helpers::WAIT && ev["isError"] != true {
            return Ok(());
        }
        let title = tool_title(&ev["toolName"], &ev["args"], true);
        let out: String = ev["result"]["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let detail = if out.len() > 4000 {
            format!("{}\n…", &out[..floor(&out, 4000)])
        } else {
            out
        };
        let mut patch = match self.waits_now() {
            // Another call of the same message still waits.
            true => json!({}),
            false => json!({"activity": "Thinking"}),
        };
        if ev["isError"] != true
            && let Some(c) = end_choice(name, &ev["args"])
        {
            patch["end_choice"] = json!(c);
        }
        if matches!(
            canonical,
            "write" | "edit" | "bash" | ether_api::helpers::TAKE
        ) && !self.run.repos.is_empty()
        {
            let now = match pi {
                Harness::Local(_) => self.diff(ws).await.into_iter().collect(),
                Harness::Remote(r) => r.changes(),
            };
            let saved = self.save_changes(&now).await?;
            ether_data::model::merge(&mut patch, &saved);
        }
        let kind = if ev["isError"] == true {
            StepKind::Error
        } else {
            StepKind::Tool
        };
        self.command = (name == "bash")
            .then(|| ev["args"]["command"].as_str())
            .flatten()
            .map(|c| c.chars().take(4000).collect());
        self.commit(Some((kind, title, Some(detail))), patch, pi.state())
            .await
    }

    /// A call of one of the tools of [`ether_helpers`]. The answer goes to
    /// the runner first: the next commit acks the call, so a call with no
    /// answer comes again after a stop of this node.
    pub(super) async fn on_helper_tool(
        &mut self,
        ev: &Value,
        pi: &mut Harness,
    ) -> Result<(), String> {
        let app = self.r.app.clone();
        let (call, name) = (
            ev["id"].as_str().unwrap_or_default().to_string(),
            ether_api::helpers::canonical(ev["name"].as_str().unwrap_or_default())
                .unwrap_or_default()
                .to_string(),
        );
        let mut take = None;
        let answer = if name == ether_api::helpers::WAIT {
            let waits = match self.waits_now() {
                true => Err(ONE_WAIT.to_string()),
                false => ether_helpers::wait(&app, &self.run, &call, &ev["args"]).await,
            };
            match waits {
                Ok(w) => return self.wait_for_helpers(call, w).await,
                Err(e) => Err(e),
            }
        } else if name == ether_api::helpers::TAKE {
            let can = matches!(&*pi, Harness::Remote(r) if r.can(ether_runner_protocol::TAKE));
            let to = &self.r.deployment;
            match ether_helpers::take(&app.helpers, to, &self.run, &call, &ev["args"], can).await {
                Ok(ether_helpers::Taken::Nothing(t)) => Ok(t),
                // The runner says how the merge ended.
                Ok(ether_helpers::Taken::Change(c)) => {
                    take = Some(c);
                    Ok(String::new())
                }
                Err(e) => Err(e),
            }
        } else {
            let state = pi.state();
            ether_helpers::on_call(
                &app.helpers,
                &self.r.deployment,
                &self.run,
                &call,
                &name,
                &ev["args"],
                state,
            )
            .await
        };
        let (text, is_error) = match answer {
            Ok(t) => (t, false),
            Err(e) => (e, true),
        };
        pi.send(
            json!({"type": "extension_ui_response", "id": call, "value": text, "is_error": is_error,
            "take": take}),
        )
        .await
        .map_err(|e| e.to_string())
    }

    /// The run waits for helpers: as on a question, but no person has to do
    /// anything, so there is no Inbox item and the thread still works.
    pub(super) async fn wait_for_helpers(
        &mut self,
        call: String,
        w: HelperWait,
    ) -> Result<(), String> {
        let activity = ether_helpers::waits_for(w.helpers.len());
        self.commit(
            None,
            json!({"state": RunState::NeedsInput, "waits_on": w, "ui_request": call,
                "activity": activity}),
            None,
        )
        .await?;
        self.idle_since = Some(tokio::time::Instant::now());
        self.r.idle_runs.start(&self.run.id);
        Ok(())
    }

    pub(super) async fn on_ui(&mut self, ev: &Value, pi: &mut Harness) -> Result<(), String> {
        let method = ev["method"].as_str().unwrap_or_default();
        if !matches!(method, "select" | "input" | "confirm" | "editor") {
            return Ok(());
        }
        if self.run.waits_on.is_some() {
            return pi
                .send(
                    json!({"type": "extension_ui_response", "id": ev["id"], "value": ONE_WAIT,
                    "is_error": true}),
                )
                .await
                .map_err(|e| e.to_string());
        }
        let text = ev["title"].as_str().unwrap_or("A question").to_string();
        let options: Vec<String> = match method {
            "confirm" => vec!["Yes".into(), "No".into()],
            _ => ev["options"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        };
        let q = Question {
            text: text.clone(),
            options: options.clone(),
        };
        let id = ev["id"].as_str().unwrap_or_default().to_string();
        let activity = self.waiting_activity();
        self.commit(
            Some((StepKind::Question, format!("{} asks: {text}", self.run.worker), None)),
            json!({"state": RunState::NeedsInput, "question": q, "ui_request": id, "activity": activity}),
            None,
        )
        .await?;
        self.idle_since = Some(tokio::time::Instant::now());
        self.r.idle_runs.start(&self.run.id);
        // The question of a helper goes to its parent, which waits for it:
        // no person has to do anything.
        if self.run.helper.is_some() {
            self.app().wake_runs.notify_one();
            return Ok(());
        }
        self.thread_patch(json!({"state": ThreadState::NeedsYou}))
            .await;
        let thread = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .map_err(|e| e.to_string())?;
        let item = InboxItem {
            effect: None,
            about: None,
            asker: None,
            pushed: None,
            resolved_by_pr: None,
            id: key_id("ib", &[&self.run.id, "question", &id, &text]),
            space: self.space.clone(),
            kind: InboxKind::Question,
            project: self.run.project.clone(),
            thread: Some(self.run.thread.clone()),
            run: Some(self.run.id.clone()),
            agent: agent_of(&self.run),
            person: thread.as_ref().and_then(Thread::person),
            title: text,
            body: format!(
                "{} · {}",
                self.run.worker,
                thread.map(|t| t.title).unwrap_or_default()
            ),
            options,
            answer: None,
            resolved: None,
            snoozed_until: None,
            created: now_ms(),
        };
        self.app().inbox(item).await.map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_data::model::Cmd;
    use ether_testkit::core;

    #[tokio::test]
    async fn prompt_includes_the_newest_message_after_500_earlier_messages() {
        let app = core("runner-prompt-over-500").await;
        let cmds = (0..501)
            .map(|n| {
                ether_data::model::put_cmd(&Message {
                    id: format!("message-{n:04}"),
                    thread: "thread".into(),
                    author: AuthorKind::Person,
                    author_id: "sam".into(),
                    author_name: "Sam".into(),
                    body: if n == 500 {
                        "newest message for the next run".into()
                    } else {
                        format!("older message {n}")
                    },
                    from: None,
                    client_id: None,
                    created: n + 1,
                    tools: Vec::new(),
                })
            })
            .collect();
        app.spaces
            .write(
                "sam-space",
                Cmd::Batch {
                    cmds,
                    effects: Vec::new(),
                },
            )
            .await
            .unwrap();

        let messages = prompt_messages(&app, "sam-space", "thread").await.unwrap();
        let prompt = prompt_text(&messages, 0, false, false, None);
        assert_eq!(messages.len(), 501);
        assert!(prompt.contains("newest message for the next run"));
    }
}
