//! The engine under the scripts of customers: QuickJS, compiled to WebAssembly, run by `wasmtime`
//! (ADR-004).
//!
//! `engine/` has what `engine.wasm` is built from, and the prelude: what a script finds beside the
//! language itself, written in JavaScript. A script has a memory of its own and the doors of its
//! [`Host`], and nothing else. It goes on for as long as its host lets it: the host is asked before
//! its memory grows and every few milliseconds, and the steps it takes are counted.

mod doors;
mod engine;
mod run;
mod ticker;

pub use doors::{Answer, Failure, Host, Refusal, RefusalKind, Stop};
pub use engine::{Engine, EngineError, Surroundings};
pub use run::{Run, Step, Stopped};
