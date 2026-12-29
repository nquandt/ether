//! For tests only (the feature `testing`): a fake of [`SaveFile`] and of
//! [`Computers`], and what each implementation must do. The tests of `ether`
//! and of `ether-e2e` run the same checks with the real ones, so they are here
//! and not in `tests/`.

use std::sync::{Arc, Mutex};

use ether_core::spaces::{Res, SpaceError};
use ether_data::tool_types::NodeBrief;
use ether_data::types::Run;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::{Computers, SaveFile, Saved};

/// A fake of [`SaveFile`]: it keeps the files in memory.
#[derive(Default)]
pub struct FakeFiles {
    /// The thread, the path and the bytes of each version.
    kept: Mutex<Vec<(String, String, String)>>,
    stopped: Mutex<bool>,
}

impl FakeFiles {
    /// From now on Ether cannot store a file.
    pub fn stop(&self) {
        *self.stopped.lock().unwrap() = true;
    }

    /// The number of versions in the thread of `run`.
    pub fn stored(&self, run: &Run) -> usize {
        let kept = self.kept.lock().unwrap();
        kept.iter().filter(|f| f.0 == run.thread).count()
    }
}

impl SaveFile for FakeFiles {
    fn save<'a>(&'a self, run: &'a Run, input: &'a Value) -> BoxFuture<'a, Res<Saved>> {
        Box::pin(async move {
            let refused = |why: &str| SpaceError::Refused(why.into());
            let path = input["path"].as_str();
            let path = path.ok_or_else(|| refused("the input does not fit"))?;
            let data = input["data"].as_str();
            let data = data.ok_or_else(|| refused("the file did not come with the call"))?;
            if *self.stopped.lock().unwrap() {
                return Err(SpaceError::Unavailable("the store is away".into()));
            }
            let mut kept = self.kept.lock().unwrap();
            let file = (run.thread.clone(), path.into(), data.into());
            let at = kept.iter().position(|f| *f == file).unwrap_or(kept.len());
            if at == kept.len() {
                kept.push(file);
            }
            Ok(Saved {
                text: format!("Saved {path}"),
                link: format!("/threads/{}/{}/files/{at}", run.space, run.thread),
            })
        })
    }
}

/// What [`save_file_contract`] needs of the files.
pub trait FilesWorld: Sync {
    fn files(&self) -> &dyn SaveFile;

    /// A run whose thread has no file.
    fn run(&self) -> &Run;

    /// The number of versions of all files in the thread of the run.
    fn stored(&self) -> BoxFuture<'_, usize>;
}

/// Checks the promises of [`SaveFile`].
pub async fn save_file_contract(w: &dyn FilesWorld) {
    let save = |input: Value| async move { w.files().save(w.run(), &input).await };
    let page = |data: &str| json!({"path": "page.txt", "data": data});
    // "one" and "two" in base64.
    let first = save(page("b25l")).await.expect("a good file");
    assert!(first.text.contains("page.txt"), "{}", first.text);
    assert!(first.link.contains(&w.run().thread), "{}", first.link);
    assert_eq!(w.stored().await, 1, "it is there when the answer comes");
    let again = save(page("b25l")).await.expect("the same file");
    assert_eq!(again.link, first.link);
    assert_eq!(w.stored().await, 1, "the same content is no new version");
    let next = save(page("dHdv")).await.expect("another content");
    assert_ne!(next.link, first.link);
    assert_eq!(w.stored().await, 2);
    for bad in [json!({"path": "page.txt"}), json!({"path": 7}), json!({})] {
        match save(bad.clone()).await {
            Err(SpaceError::Refused(why)) => assert!(!why.is_empty()),
            Err(e) => panic!("{bad} is wrong, and Ether works: {e}"),
            Ok(_) => panic!("{bad} is no file"),
        }
    }
    assert_eq!(w.stored().await, 2, "a refusal stores nothing");
}

/// A fake of [`Computers`]: the ones that the test gives.
pub struct FakeComputers(pub Vec<(&'static str, bool)>);

impl FakeComputers {
    pub fn new(list: &[(&'static str, bool)]) -> Arc<FakeComputers> {
        Arc::new(FakeComputers(list.into()))
    }
}

impl Computers for FakeComputers {
    fn list(&self) -> BoxFuture<'_, Vec<NodeBrief>> {
        let brief = |(name, online): &(&str, bool)| NodeBrief {
            name: (*name).into(),
            online: *online,
            problem: None,
        };
        Box::pin(async move { self.0.iter().map(brief).collect() })
    }
}

/// Checks the promises of [`Computers`]. `here` is the name of this computer;
/// None where the servers belong to a company.
pub async fn computers_contract(c: &dyn Computers, here: Option<&str>) {
    let list = c.list().await;
    let Some(here) = here else {
        assert!(list.is_empty(), "the servers of a company are not listed");
        return;
    };
    let me: Vec<_> = list.iter().filter(|n| n.name == here).collect();
    assert_eq!(me.len(), 1, "this computer is there once");
    assert!(me[0].online, "this computer is online");
}
