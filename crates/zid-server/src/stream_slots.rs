//! Per-service cap on concurrent event streams (`GET /v1/events/stream`).
//!
//! Each open stream holds a [`StreamSlot`]; dropping it (the stream ended
//! or the client went away) frees the slot. The count is per server
//! instance: several instances each allow the cap, which still bounds what
//! one leaked or abusive key can hold open on any one of them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use uuid::Uuid;

/// Default of `SSE_MAX_STREAMS_PER_SERVICE`.
const DEFAULT_MAX_STREAMS_PER_SERVICE: usize = 5;

/// Open-stream counts per service, bounded by `max_per_service`.
#[derive(Debug)]
pub struct StreamSlots {
    max_per_service: usize,
    open: Mutex<HashMap<Uuid, usize>>,
}

/// One open stream of a service; frees its slot when dropped.
#[derive(Debug)]
pub struct StreamSlot {
    slots: Arc<StreamSlots>,
    service_id: Uuid,
}

impl StreamSlots {
    /// At most `max_per_service` concurrent streams per service.
    pub fn new(max_per_service: usize) -> Self {
        Self {
            max_per_service,
            open: Mutex::new(HashMap::new()),
        }
    }

    /// The cap from `SSE_MAX_STREAMS_PER_SERVICE` (default 5).
    pub fn from_env() -> Self {
        let max = std::env::var("SSE_MAX_STREAMS_PER_SERVICE")
            .ok()
            .and_then(|raw| raw.trim().parse().ok())
            .unwrap_or(DEFAULT_MAX_STREAMS_PER_SERVICE);
        Self::new(max)
    }

    /// A slot for another stream of `service_id`, or `None` when the
    /// service already has `max_per_service` streams open.
    pub fn try_acquire(self: &Arc<Self>, service_id: Uuid) -> Option<StreamSlot> {
        // The map is consistent after any panic (each update is one
        // statement), so a poisoned lock is still safe to use.
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let count = open.entry(service_id).or_insert(0);
        if *count >= self.max_per_service {
            return None;
        }
        *count += 1;
        Some(StreamSlot {
            slots: Arc::clone(self),
            service_id,
        })
    }

    /// Streams of `service_id` open now.
    pub fn open_streams(&self, service_id: Uuid) -> usize {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.get(&service_id).copied().unwrap_or(0)
    }

    fn release(&self, service_id: Uuid) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = open.get_mut(&service_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.remove(&service_id);
            }
        }
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        self.slots.release(self.service_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_streams_per_service_and_frees_slots_on_drop() {
        let slots = Arc::new(StreamSlots::new(2));
        let (service, other) = (Uuid::new_v4(), Uuid::new_v4());

        let first = slots.try_acquire(service).unwrap();
        let _second = slots.try_acquire(service).unwrap();
        assert!(slots.try_acquire(service).is_none(), "cap reached");
        assert!(
            slots.try_acquire(other).is_some(),
            "other services unaffected"
        );

        drop(first);
        assert_eq!(slots.open_streams(service), 1);
        assert!(slots.try_acquire(service).is_some(), "freed slot reused");
    }

    #[test]
    fn dropping_every_slot_forgets_the_service() {
        let slots = Arc::new(StreamSlots::new(1));
        let service = Uuid::new_v4();
        drop(slots.try_acquire(service).unwrap());
        assert_eq!(slots.open_streams(service), 0);
        assert!(slots.open.lock().unwrap().is_empty());
    }
}
