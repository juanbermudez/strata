//! A ticket belongs to one local store. Only a terminal poll consumes it.

use crate::platform::{AssetTicket, PlatformError, TicketId};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Default)]
struct State {
    generation: u32,
    next: u32,
    slots: BTreeMap<TicketId, AssetTicket>,
}

/// Clones share the local completion queue with browser callbacks.
#[derive(Clone, Default)]
pub struct Tickets(Rc<RefCell<State>>);

impl Tickets {
    pub fn generation(&self) -> u32 {
        self.0.borrow().generation
    }

    pub fn reset(&self) {
        let mut state = self.0.borrow_mut();
        state.generation = state
            .generation
            .checked_add(1)
            .expect("ticket generation exhausted");
        state.next = 0;
        state.slots.clear();
    }

    pub fn allocate(&self) -> TicketId {
        let mut state = self.0.borrow_mut();
        state.next = state.next.checked_add(1).expect("ticket ids exhausted");
        let id = TicketId((u64::from(state.generation) << 32) | u64::from(state.next));
        state.slots.insert(id, AssetTicket::Pending);
        id
    }

    pub fn complete(&self, id: TicketId, result: Result<Vec<u8>, PlatformError>) -> bool {
        let mut state = self.0.borrow_mut();
        let Some(slot @ AssetTicket::Pending) = state.slots.get_mut(&id) else {
            return false;
        };
        *slot = match result {
            Ok(bytes) => AssetTicket::Ready(bytes),
            Err(error) => AssetTicket::Failed(error),
        };
        true
    }

    pub fn poll(&self, id: TicketId) -> AssetTicket {
        use std::collections::btree_map::Entry;
        match self.0.borrow_mut().slots.entry(id) {
            Entry::Occupied(entry) if matches!(entry.get(), AssetTicket::Pending) => {
                AssetTicket::Pending
            }
            Entry::Occupied(entry) => entry.remove(),
            Entry::Vacant(_) => AssetTicket::Failed(PlatformError::Unavailable(
                "unknown or drained ticket".into(),
            )),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn spawn(
        &self,
        work: impl std::future::Future<Output = Result<Vec<u8>, PlatformError>> + 'static,
    ) -> TicketId {
        let id = self.allocate();
        let queue = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = work.await;
            queue.complete(id, result);
        });
        id
    }
}
