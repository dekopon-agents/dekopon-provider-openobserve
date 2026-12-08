//! The backend-neutral half of Dekopon's telemetry-query providers.
//!
//! Nothing here is a security bound. The broker owns authorization, egress, and credential
//! injection; every bound in this crate is a courtesy to the caller and a bound on what this guest
//! will *ask for*. The host's refusals stay the backstop, and the tests say which is which.
//!
//! Unlike dekopon's own crates a guest cannot `#![forbid(unsafe_code)]` end to end — the generated
//! component bindings contain `unsafe` by construction — but this crate generates none, so it can.

#![forbid(unsafe_code)]

pub mod backend;
pub mod fit;
pub mod grammar;
pub mod output;
pub mod projection;
pub mod query;
pub mod table;
pub mod window;

pub use backend::{Backend, run};
pub use query::{Query, QueryError};
