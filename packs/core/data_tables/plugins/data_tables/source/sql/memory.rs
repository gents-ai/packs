//! Explicit byte-budget accounting shared by all buffering operators in a query.
//!
//! Operators (sort, hash aggregate, hash join, distinct, window, set ops, subquery
//! materialization) reserve bytes before retaining rows or state; when a reservation
//! would pass the pool limit, the query fails cleanly with [`EngineError::ResourcesExhausted`].
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::engine::EngineError;

/// A fixed-size memory pool shared across all operators of one query execution.
#[derive(Debug)]
pub struct MemoryPool {
    limit: usize,
    used: AtomicUsize,
}

impl MemoryPool {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            used: AtomicUsize::new(0),
        })
    }

    fn try_add(&self, bytes: usize) -> Result<(), EngineError> {
        if bytes == 0 {
            return Ok(());
        }
        let mut cur = self.used.load(Ordering::Relaxed);
        loop {
            let next = cur.checked_add(bytes).ok_or_else(|| {
                EngineError::ResourcesExhausted(format!(
                    "memory pool exhausted (limit {} bytes)",
                    self.limit
                ))
            })?;
            if next > self.limit {
                return Err(EngineError::ResourcesExhausted(format!(
                    "memory pool exhausted ({next} > {} bytes)",
                    self.limit
                )));
            }
            match self
                .used
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Ok(()),
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn reserve(self: &Arc<Self>, bytes: usize) -> Result<Reservation, EngineError> {
        let mut r = Reservation::new(Arc::clone(self));
        r.grow(bytes)?;
        Ok(r)
    }

    fn sub(&self, bytes: usize) {
        if bytes > 0 {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
        }
    }
}

/// RAII reservation of bytes in a [`MemoryPool`]. Releases its bytes on drop.
#[derive(Debug)]
pub struct Reservation {
    pool: Arc<MemoryPool>,
    held: usize,
}

impl Reservation {
    pub fn new(pool: Arc<MemoryPool>) -> Self {
        Self { pool, held: 0 }
    }

    pub fn grow(&mut self, bytes: usize) -> Result<(), EngineError> {
        self.pool.try_add(bytes)?;
        self.held += bytes;
        Ok(())
    }

    pub fn free(&mut self) {
        self.pool.sub(self.held);
        self.held = 0;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.free();
    }
}
