//! The radio programmer for a web page. The page sends one [`Call`] at a time as JSON and gets
//! JSON back; calls that reach a radio block, so they belong in a worker.

pub mod call;
#[cfg(target_arch = "wasm32")]
mod page;

pub use call::{Answer, Call, Failure, answer};
