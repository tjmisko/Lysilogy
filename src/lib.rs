//! Lysilogy: a graph of research literature over a local library, and the server that
//! reads it.

pub mod api;
pub mod config;
pub mod extract;
pub mod fields;
pub mod identify;
pub mod ingest;
pub mod library;
pub mod model;
pub mod openalex;
pub mod store;

pub use store::{Error, Result, Store};
