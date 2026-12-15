//! Lysilogy: a graph of research literature over a local library, and the server that
//! reads it.

pub mod graph;
pub mod model;
pub mod query;
pub mod store;

pub use store::{Error, Result, Store};
