//! What a run in a quick chat must know. The quick chats themselves are in
//! `ether_threads::quick`.

use crate::types::Thread;

/// The rules for the Assistant in a quick chat, for the system prompt.
pub fn rules(t: &Thread) -> Option<String> {
    if !t.quick {
        return None;
    }
    let mut s = String::from(
        "\nThis is a quick chat: the person asked from a page of Ether and wants a short answer.\n\
         - Answer in a few sentences. Name work items by their key (`BIL-212`), so Ether can show them as cards.\n\
         - Read only: change no files. When the answer needs a change in code, say so: the person can keep the chat as a thread or start one.\n",
    );
    if let Some(c) = &t.context {
        s.push_str(&format!("- The page: {c}\n"));
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    fn chat(quick: bool, expires: Option<u64>) -> Thread {
        Thread {
            id: "th-1".into(),
            space: "me-ana".into(),
            project: None,
            repos: Vec::new(),
            title: "What is stuck?".into(),
            past_titles: Vec::new(),
            note: String::new(),
            tags: Vec::new(),
            agent_tags: Vec::new(),
            rejected_agent_tags: Vec::new(),
            links: Vec::new(),
            created_by: "p-ana".into(),
            worker: "Assistant".into(),
            state: ThreadState::Idle,
            run: None,
            work_item: None,
            prs: Vec::new(),
            created: 1000,
            updated: 1000,
            source: None,
            quick,
            expires,
            context: Some("Billing · Work board · 29 items".into()),
            agent: None,
            imported: None,
            local: None,
            from_chat: false,
            helper: None,
        }
    }

    #[test]
    fn the_rules_name_the_page_and_read_only() {
        let r = rules(&chat(true, Some(1))).unwrap();
        assert!(r.contains("Read only"), "{r}");
        assert!(
            r.contains("The page: Billing · Work board · 29 items"),
            "{r}"
        );
        assert_eq!(rules(&chat(false, None)), None);
    }
}
