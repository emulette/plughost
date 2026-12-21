//! Locking the sender's shared state.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks one of the sender's mutexes. A lock a panic poisoned is taken as the panic left it: a library does not end
/// the process it runs in, and every state the sender guards stays whole between its statements.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned: PoisonError<MutexGuard<'_, T>>| {
            tracing::error!("a sender lock was poisoned by a panic; the state it guards is used as the panic left it");
            poisoned.into_inner()
        })
}
