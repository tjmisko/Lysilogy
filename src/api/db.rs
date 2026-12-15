//! The store shared by request handlers. SQLite calls block, so each runs on Tokio's
//! blocking pool: writes through one connection, reads through a few read-only ones
//! that WAL lets run beside the writer.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Semaphore;

use super::error::ApiError;
use crate::store::{self, Store};

#[derive(Clone)]
pub struct Db {
    inner: Arc<Inner>,
}

struct Inner {
    writer: Mutex<Store>,
    readers: Mutex<Vec<Store>>,
    reader_count: usize,
    permits: Semaphore,
}

impl Db {
    /// Opens the store at `path` with one writer and `readers` read-only connections.
    pub fn open(path: &Path, readers: usize) -> store::Result<Self> {
        let writer = Store::open(path)?;
        let readers = (0..readers).map(|_| Store::open_reader(path)).collect::<store::Result<Vec<_>>>()?;
        Ok(Self::new(writer, readers))
    }

    /// Serves every call through one connection, as an in-memory store needs.
    #[must_use]
    pub fn single(store: Store) -> Self {
        Self::new(store, Vec::new())
    }

    fn new(writer: Store, readers: Vec<Store>) -> Self {
        let reader_count = readers.len();
        let permits = Semaphore::new(reader_count);
        let inner = Inner { writer: Mutex::new(writer), readers: Mutex::new(readers), reader_count, permits };
        Self { inner: Arc::new(inner) }
    }

    /// Runs `query` on a reader, or on the writer when there are no readers.
    pub async fn read<T, F>(&self, query: F) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> store::Result<T> + Send + 'static,
    {
        if self.inner.reader_count == 0 {
            return self.write(move |store| query(store)).await;
        }
        // Closed never; a permit means a reader is free in the pool.
        let Ok(_permit) = self.inner.permits.acquire().await else {
            return self.write(move |store| query(store)).await;
        };
        let reader = self.inner.readers.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let Some(reader) = reader else {
            // A reader lost to a panicking query; serve this one from the writer.
            return self.write(move |store| query(store)).await;
        };
        let (reader, result) = tokio::task::spawn_blocking(move || {
            let result = query(&reader);
            (reader, result)
        })
        .await?;
        self.inner.readers.lock().unwrap_or_else(PoisonError::into_inner).push(reader);
        Ok(result?)
    }

    /// Runs `change` on the writer.
    pub async fn write<T, F>(&self, change: F) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> store::Result<T> + Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        let result = tokio::task::spawn_blocking(move || {
            // A panic mid-transaction rolled it back when the transaction dropped, so the
            // connection is still sound.
            let mut writer = inner.writer.lock().unwrap_or_else(PoisonError::into_inner);
            change(&mut writer)
        })
        .await?;
        Ok(result?)
    }
}
