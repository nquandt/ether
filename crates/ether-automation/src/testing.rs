//! For tests only (the feature `testing`): a fake of [`Starters`], and what each
//! `Starters` must do. A test of `ether-e2e` runs the same checks with the
//! people of a company, so they are here and not in `tests/`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ether_core::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Person;
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::{MayStart, Starters};

/// A fake of [`Starters`]: everybody may, but for the people that the test
/// names.
pub struct FakeStarters {
    core: Arc<Core>,
    says: Mutex<HashMap<String, MayStart>>,
    asked: Mutex<Vec<String>>,
}

impl FakeStarters {
    pub fn new(core: Arc<Core>) -> Arc<FakeStarters> {
        Arc::new(FakeStarters {
            core,
            says: Mutex::default(),
            asked: Mutex::default(),
        })
    }

    /// What it says about `person` from now on.
    pub fn say(&self, person: &str, may: MayStart) {
        self.says.lock().unwrap().insert(person.into(), may);
    }

    /// The people that it was asked about since the last call.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

impl Starters for FakeStarters {
    fn may_start<'a>(&'a self, person: &'a str) -> BoxFuture<'a, MayStart> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(person.into());
            let may = self.says.lock().unwrap().get(person).copied();
            if may == Some(MayStart::No) {
                let gone = json!({ "inactive": true });
                let spaces = &self.core.spaces;
                let gone = spaces.patch::<Person>(DEPLOYMENT, person, gone).await;
                gone.expect("the person is stored");
            }
            may.unwrap_or(MayStart::Yes)
        })
    }
}

/// What [`starters_contract`] needs of the people.
pub trait StartersWorld: Sync {
    fn starters(&self) -> &dyn Starters;

    fn core(&self) -> &Core;

    /// A person, always the same one.
    fn person(&self) -> &str;

    /// From now on the access of the person is as `may` says: they signed
    /// in, they lost it, or nobody could check it for too long.
    fn make(&self, may: MayStart) -> BoxFuture<'_, ()>;
}

/// Checks the promises of [`Starters`].
pub async fn starters_contract(w: &dyn StartersWorld) {
    // An earlier answer never counts, whether it was better or worse.
    use MayStart::{No, SignIn, Yes};
    let inactive = async || {
        let p = w.core().spaces.get::<Person>(DEPLOYMENT, w.person()).await;
        p.unwrap().expect("the person is stored").inactive
    };
    for want in [Yes, SignIn, Yes] {
        w.make(want).await;
        for _ in 0..2 {
            assert_eq!(w.starters().may_start(w.person()).await, want);
            assert!(!inactive().await, "{want:?} takes no access away");
        }
    }
    w.make(No).await;
    assert_eq!(w.starters().may_start(w.person()).await, No);
    assert!(inactive().await, "the callers ask no more");
}
