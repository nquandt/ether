//! The Echo model: fixed answers with no model account.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

/// A model with fixed answers, in the OpenAI chat shape. It writes one file,
/// asks a question when the task says "ask me", and then ends. It makes the
/// whole loop work with no model account. For tries of the web client: when
/// the task says "markdown", the answer shows the Markdown that models write;
/// when it says "keep the changes" or "ship it", the model calls the tool
/// for the end of the message; when it says "fail me", the first two calls
/// with that task fail (the run fails after its one retry), and a Retry then
/// works.
pub fn echo(body: &[u8]) -> Response {
    let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if let Some(e) = echo_failure(&req) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": e, "type": "invalid_request_error"}})),
        )
            .into_response();
    }
    let msgs = req["messages"].as_array().cloned().unwrap_or_default();
    let last = msgs.last().cloned().unwrap_or(Value::Null);
    let task = msgs
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default();
    let tool_results: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
    let asked = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "ask_person"))
    });
    // A task that only asks: no file changes.
    let nothing = task.to_lowercase().contains("change nothing");
    let wrote = msgs.iter().any(|m| {
        m["tool_calls"]
            .as_array()
            .is_some_and(|c| c.iter().any(|t| t["function"]["name"] == "write"))
    });
    let recalled = msgs.iter().any(|m| {
        m["tool_calls"].as_array().is_some_and(|c| {
            c.iter().any(|t| {
                t["function"]["name"] == "recall_search"
                    || t["function"]["name"] == "ether_recall_search"
            })
        })
    });
    let read = msgs.iter().any(|m| {
        m["tool_calls"].as_array().is_some_and(|c| {
            c.iter().any(|t| {
                t["function"]["name"] == "recall_read_thread"
                    || t["function"]["name"] == "ether_thread_read"
            })
        })
    });
    let stream = req["stream"].as_bool().unwrap_or(false);
    let recall_words = recall_words(&task);
    let read_words = read_words(&task);

    let first_line = task.lines().next().unwrap_or("the task").trim().to_string();
    // `use tool <name> <JSON>`: calls that one tool, then says its answer.
    let used = use_tool(&task);
    // `then tool <name> <JSON>` on lines of their own: one call after the
    // other, then the answers of all.
    let next = next_tool(&msgs);
    let (tools, text): (Vec<(&str, Value)>, String) = if let Some(next) = &next {
        match next {
            Ok((name, args)) => (vec![(name.as_str(), args.clone())], String::new()),
            Err(said) => (Vec::new(), said.clone()),
        }
    } else if let Some((name, args)) = &used {
        match called_now(&msgs, name) {
            false => (vec![(name.as_str(), args.clone())], String::new()),
            true => (
                Vec::new(),
                format!("The tool said:\n\n{}", text_of(&last["content"])),
            ),
        }
    } else if let Some((space, thread)) = &read_words
        && !read
    {
        (
            vec![(
                offered(&req, "ether_thread_read", "recall_read_thread"),
                json!({"space": space, "thread": thread}),
            )],
            String::new(),
        )
    } else if read_words.is_some() && last["role"] == "tool" {
        let found = tool_results
            .last()
            .map(|m| text_of(&m["content"]))
            .unwrap_or_default();
        (Vec::new(), format!("From the thread:\n\n{found}"))
    } else if let Some(q) = &recall_words
        && !recalled
    {
        (
            vec![(
                offered(&req, "ether_recall_search", "recall_search"),
                json!({"q": q}),
            )],
            String::new(),
        )
    } else if recall_words.is_some() && last["role"] == "tool" {
        let found = tool_results
            .last()
            .map(|m| text_of(&m["content"]))
            .unwrap_or_default();
        (Vec::new(), format!("From your history:\n\n{found}"))
    } else if task.to_lowercase().contains("ask me") && !asked {
        (
            vec![(
                "ask_person",
                json!({"question": "Keep the old route as a redirect?", "options": ["Keep as redirect", "Remove it"]}),
            )],
            String::new(),
        )
    } else if !nothing && (!wrote || last["role"] == "user") {
        let answer = tool_results
            .iter()
            .rev()
            .map(|m| text_of(&m["content"]))
            .next()
            .unwrap_or_default();
        let rounds = msgs.iter().filter(|m| m["role"] == "user").count();
        let mut content = format!("# Notes from Ether\n\nTask: {first_line}\n\nRound {rounds}.\n");
        if asked {
            content.push_str(&format!("\nAnswer from the person: {answer}\n"));
        }
        (
            echo_folders(&msgs, &task)
                .iter()
                .map(|dir| {
                    let path = format!("{dir}ether-notes.md");
                    ("write", json!({"path": path, "content": content}))
                })
                .collect(),
            String::new(),
        )
    } else if let Some(t) = end_tool(&task)
        && (nothing || last["tool_call_id"].as_str().is_some())
        && !called_now(&msgs, t)
    {
        let args = match t {
            "keep_changes" => json!({"reason": "You asked for no push"}),
            _ => json!({}),
        };
        (vec![(t, args)], String::new())
    } else if task.to_lowercase().contains("markdown") {
        (Vec::new(), echo_markdown(&first_line))
    } else {
        (
            Vec::new(),
            format!("I wrote `ether-notes.md` for: {first_line}"),
        )
    };

    let id = format!("echo-{}", ether_data::util::random_hex(4));
    let usage = json!({"prompt_tokens": 120, "completion_tokens": 30, "total_tokens": 150});
    let calls: Vec<Value> = tools
        .iter()
        .enumerate()
        .map(|(i, (name, args))| {
            json!({"index": i, "id": format!("call_{id}_{i}"), "type": "function",
                "function": {"name": name, "arguments": args.to_string()}})
        })
        .collect();
    let (delta, finish) = match calls.is_empty() {
        false => (
            json!({"role": "assistant", "tool_calls": calls}),
            "tool_calls",
        ),
        true => (json!({"role": "assistant", "content": text}), "stop"),
    };
    if !stream {
        let mut message = delta.clone();
        if let Some(calls) = message["tool_calls"].as_array_mut() {
            for c in calls {
                c.as_object_mut().map(|o| o.remove("index"));
            }
        }
        let v = json!({"id": id, "object": "chat.completion", "model": "echo",
            "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage});
        return (StatusCode::OK, axum::Json(v)).into_response();
    }
    let chunk = |delta: Value, finish: Option<&str>, usage: Option<Value>| {
        let mut c = json!({"id": id, "object": "chat.completion.chunk", "model": "echo",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        if let Some(u) = usage {
            c["usage"] = u;
        }
        format!("data: {c}\n\n")
    };
    let mut sse = chunk(delta, None, None);
    sse.push_str(&chunk(json!({}), Some(finish), Some(usage)));
    sse.push_str("data: [DONE]\n\n");
    (StatusCode::OK, [("content-type", "text/event-stream")], sse).into_response()
}

/// The tool call that a task of the Echo model asks for, on a line of its
/// own: `use tool ether_work_list {"project": "Billing"}`.
fn use_tool(task: &str) -> Option<(String, Value)> {
    let line = task
        .lines()
        .find_map(|l| l.trim().strip_prefix("use tool "))?;
    let (name, args) = line.split_once(' ').unwrap_or((line, "{}"));
    Some((name.to_string(), serde_json::from_str(args).ok()?))
}

/// The next tool call of a task of the Echo model that has lines with
/// `then tool <name> <JSON>`, or after the last one what the tools said. In
/// the JSON, `$1` is the ID of the first helper that the task started, and
/// so on.
fn next_tool(msgs: &[Value]) -> Option<Result<(String, Value), String>> {
    const THEN: &str = "then tool ";
    let has = |m: &Value| {
        let text = text_of(&m["content"]);
        text.lines().any(|l| l.trim_start().starts_with(THEN))
    };
    let at = msgs.iter().rposition(|m| m["role"] == "user" && has(m))?;
    let task = text_of(&msgs[at]["content"]);
    let lines: Vec<&str> = task
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix(THEN))
        .collect();
    let said: Vec<String> = msgs[at..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| text_of(&m["content"]))
        .collect();
    let Some(line) = lines.get(said.len()) else {
        return Some(Err(format!("The tools said:\n\n{}", said.join("\n\n"))));
    };
    let (name, args) = line.split_once(' ').unwrap_or((line, "{}"));
    let mut args = args.to_string();
    let ids = said
        .iter()
        .filter_map(|s| s.split_once("Its ID is ")?.1.split_once(". "));
    for (i, (id, _)) in ids.enumerate() {
        args = args.replace(&format!("${}", i + 1), id);
    }
    Some(Ok((name.into(), serde_json::from_str(&args).ok()?)))
}

/// The tool that a task of the Echo model asks for at its end.
fn end_tool(task: &str) -> Option<&'static str> {
    let t = task.to_lowercase();
    match () {
        () if t.contains("keep the changes") => Some("keep_changes"),
        () if t.contains("ship it") => Some("open_pr"),
        () => None,
    }
}

/// `new` if the request offers a tool with that name, else `old` (the stdio
/// path has the older names).
fn offered<'a>(req: &Value, new: &'a str, old: &'a str) -> &'a str {
    let has = req["tools"]
        .as_array()
        .is_some_and(|t| t.iter().any(|t| t["function"]["name"] == new));
    if has { new } else { old }
}

/// Whether the model called `tool` since the person's last message.
fn called_now(msgs: &[Value], tool: &str) -> bool {
    msgs.iter()
        .rev()
        .take_while(|m| m["role"] != "user")
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .any(|c| c["function"]["name"] == tool)
}

/// The tasks that said "fail me", with the calls that failed for each.
static ECHO_FAILS: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Default::default);

/// The error of an Echo call that must fail: the first two calls whose task
/// says "fail me".
fn echo_failure(req: &Value) -> Option<String> {
    let task = req["messages"]
        .as_array()?
        .iter()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))?;
    if !task.to_lowercase().contains("fail me") {
        return None;
    }
    let mut fails = ECHO_FAILS.lock().expect("lock");
    let n = fails.entry(task).or_default();
    if *n >= 2 {
        return None;
    }
    *n += 1;
    Some("The try-out model failed on purpose: the task says \"fail me\".".into())
}

/// Where Echo writes: the folder of each repository that the instructions
/// list (see `repos_text` of the runner), or the work folder if there is
/// none. A task that says "only in <folder>" gets that folder alone.
fn echo_folders(msgs: &[Value], task: &str) -> Vec<String> {
    let system = msgs
        .iter()
        .filter(|m| matches!(m["role"].as_str(), Some("system" | "developer")))
        .map(|m| text_of(&m["content"]))
        .collect::<Vec<_>>()
        .join("\n");
    let all: Vec<&str> = system
        .lines()
        .filter_map(|l| l.strip_prefix("- /work/")?.split_once(": "))
        .map(|(folder, _)| folder)
        .collect();
    let only = task
        .split_once("only in ")
        .and_then(|(_, t)| t.split_whitespace().next());
    match all.as_slice() {
        [] => vec![String::new()],
        l => l
            .iter()
            .filter(|f| only.is_none_or(|o| !l.contains(&o) || o == **f))
            .map(|f| format!("{f}/"))
            .collect(),
    }
}

/// The answer to a task that says "markdown": the parts that models write.
fn echo_markdown(first_line: &str) -> String {
    format!(
        "## Plan for: {first_line}\n\n\
         Steps, with **bold**, *italic* and `code`:\n\n\
         - [x] Read the payouts worker\n\
         - [x] Add a retry queue with back-off\n\
         - [ ] Update the tests\n\
         - [ ] Open a PR\n\n\
         1. First\n\
         2. Second\n   - a nested point\n\n\
         ```ts\nexport const retries = 3;\nexport function backoff(n: number) {{\n  return 2 ** n * 1000;\n}}\n```\n\n\
         | File | Change |\n| :--- | ---: |\n| `src/worker.ts` | +12 |\n| `src/queue.ts` | +40 |\n\n\
         > Note: the old route stays as a redirect.\n\n\
         See https://example.com/docs for more."
    )
}

/// The words after "recall" in a task (for Echo): "recall roof cost" calls
/// the recall_search tool with "roof cost".
fn recall_words(task: &str) -> Option<String> {
    let at = task.to_ascii_lowercase().find("recall ")?;
    let words = task[at + "recall ".len()..].lines().next()?.trim();
    (!words.is_empty()).then(|| words.to_string())
}

/// The space and thread after "read thread" in a task (for Echo): "read
/// thread sp-1 th-2" calls the recall_read_thread tool for that thread.
fn read_words(task: &str) -> Option<(String, String)> {
    let at = task.to_ascii_lowercase().find("read thread ")?;
    let mut words = task[at + "read thread ".len()..]
        .lines()
        .next()?
        .split_whitespace();
    Some((words.next()?.to_string(), words.next()?.to_string()))
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(task: &str) -> Value {
        json!({"messages": [{"role": "user", "content": task}]})
    }

    #[test]
    fn echo_writes_in_each_repository() {
        let msgs = [json!({"role": "system", "content":
            "Folders:\n- /work/app: team/app on GitHub\n- /work/site: team/site on GitHub\n"})];
        assert_eq!(echo_folders(&msgs, "Write"), ["app/", "site/"]);
        assert_eq!(echo_folders(&msgs, "Write only in site now"), ["site/"]);
        assert_eq!(echo_folders(&[], "Write"), [""]);
    }

    #[test]
    fn echo_fails_the_first_two_calls_of_a_fail_me_task_then_works() {
        let req = call("Please fail me, test 1");
        assert!(echo_failure(&req).is_some());
        assert!(echo_failure(&req).is_some());
        assert!(echo_failure(&req).is_none());
        assert!(echo_failure(&call("A normal task")).is_none());
    }

    #[test]
    fn echo_answers_markdown_with_a_task_list_code_and_a_table() {
        let md = echo_markdown("Show markdown");
        assert!(md.contains("- [x] Read the payouts worker"));
        assert!(md.contains("```ts\nexport const retries = 3;"));
        assert!(md.contains("| File | Change |\n| :--- | ---: |"));
    }

    async fn echo_json(req: Value) -> Value {
        let r = echo(req.to_string().as_bytes());
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&b).unwrap()
    }

    #[tokio::test]
    async fn echo_recalls_then_answers_with_what_it_found() {
        assert_eq!(
            recall_words("Recall roof cost\nmore").as_deref(),
            Some("roof cost")
        );
        assert_eq!(recall_words("Tidy the README"), None);
        let first = echo_json(call("recall roof cost")).await;
        let tc = &first["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(tc["name"], "recall_search");
        assert_eq!(tc["arguments"], json!({"q": "roof cost"}).to_string());
        let second = echo_json(json!({"messages": [
            {"role": "user", "content": "recall roof cost"},
            {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "recall_search", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "1. [message] 2026-01-02 roof 12400"},
        ]}))
        .await;
        let text = second["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(text.starts_with("From your history:"), "{text}");
        assert!(text.contains("roof 12400"), "{text}");
    }

    #[tokio::test]
    async fn echo_reads_a_thread_then_answers_with_it() {
        assert_eq!(
            read_words("Please read thread sp-1 th-2 now"),
            Some(("sp-1".into(), "th-2".into()))
        );
        assert_eq!(read_words("read thread sp-1"), None);
        let first = echo_json(call("read thread sp-1 th-2")).await;
        let tc = &first["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(tc["name"], "recall_read_thread");
        assert_eq!(
            tc["arguments"],
            json!({"space": "sp-1", "thread": "th-2"}).to_string()
        );
        let second = echo_json(json!({"messages": [
            {"role": "user", "content": "read thread sp-1 th-2"},
            {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "recall_read_thread", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "no such thread"},
        ]}))
        .await;
        let text = second["choices"][0]["message"]["content"].as_str().unwrap();
        assert_eq!(text, "From the thread:\n\nno such thread");
    }
}
