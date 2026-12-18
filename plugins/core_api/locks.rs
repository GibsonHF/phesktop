use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

// ---------------------------------------------------------------------------
// Lock helpers & shared capacity limits (poison-safe, zero `.unwrap()`)
// ---------------------------------------------------------------------------

pub(super) const MAX_NOTICES_QUEUE: usize = 64;
pub(super) const MAX_API_REGISTRY_ENTRIES: usize = 256;

pub(super) fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}
