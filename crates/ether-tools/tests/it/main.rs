//! The Ether tools of a run. No node starts: the tests give each call to
//! [`ether_tools::serve`] with its run, as the gateway does. Text in a thread can
//! tell a model to call anything, so each test acts as a model that does. What
//! needs the token of a run, or a change over the API of another feature, is in
//! the tests of `ether-e2e`.

mod seams;
mod tags;
mod tools;
mod world;
