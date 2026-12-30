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
