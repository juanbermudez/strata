//! Verified asset admission and one IndexedDB operation per save ticket.

use super::tickets::Tickets;
use crate::platform::{
    sha256_product_id, AssetStore, AssetTicket, PlatformError, ProductId, SaveStore, TicketId,
};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{BTreeMap, VecDeque};

fn verify(id: ProductId, bytes: Vec<u8>) -> Result<Vec<u8>, PlatformError> {
    if sha256_product_id(&bytes) != id {
        return Err(PlatformError::DigestMismatch);
    }
    Ok(bytes)
}

#[derive(Default)]
pub struct WebAssetStore {
    tickets: Tickets,
    #[cfg(target_arch = "wasm32")]
    cache: browser::Cache,
    #[cfg(not(target_arch = "wasm32"))]
    cache: LocalCache,
}

impl WebAssetStore {
    /// Complete only after verification and either a successful write or memory fallback.
    pub fn admit(&mut self, id: ProductId, bytes: Vec<u8>) -> TicketId {
        let verified = verify(id, bytes);
        #[cfg(target_arch = "wasm32")]
        {
            let cache = self.cache.clone();
            self.tickets.spawn(async move {
                let bytes = verified?;
                cache
                    .put(&id.0, js_sys::Uint8Array::from(bytes.as_slice()))
                    .await
                    .map_err(browser::error)?;
                Ok(bytes)
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ticket = self.tickets.allocate();
            if let Ok(bytes) = &verified {
                self.cache.put(id, bytes.clone());
            }
            self.tickets.complete(ticket, verified);
            ticket
        }
    }
}

impl AssetStore for WebAssetStore {
    fn request(&mut self, id: &ProductId) -> TicketId {
        #[cfg(target_arch = "wasm32")]
        return self.lookup(*id, wasm_bindgen::JsValue::UNDEFINED);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ticket = self.tickets.allocate();
            let result = self
                .cache
                .memory
                .get(id)
                .or_else(|| self.cache.opfs.get(id))
                .cloned()
                .ok_or_else(|| PlatformError::Unavailable("asset cache miss".into()))
                .and_then(|bytes| verify(*id, bytes));
            self.tickets.complete(ticket, result);
            ticket
        }
    }

    fn poll(&mut self, ticket: TicketId) -> AssetTicket {
        self.tickets.poll(ticket)
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct LocalCache {
    opfs: BTreeMap<ProductId, Vec<u8>>,
    memory: BTreeMap<ProductId, Vec<u8>>,
    quota: Option<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl LocalCache {
    fn put(&mut self, id: ProductId, bytes: Vec<u8>) {
        let used: usize = self.opfs.values().map(Vec::len).sum();
        if self
            .quota
            .is_some_and(|limit| used.saturating_add(bytes.len()) > limit)
        {
            self.memory.insert(id, bytes);
        } else {
            self.opfs.insert(id, bytes);
            self.memory.remove(&id);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl WebAssetStore {
    /// Model quota loss in the local cache without losing verified products.
    pub fn set_quota(&mut self, bytes: usize) {
        self.cache.quota = Some(bytes);
        if self.cache.opfs.values().map(Vec::len).sum::<usize>() > bytes {
            self.cache.memory.append(&mut self.cache.opfs);
        }
    }

    pub fn in_memory(&self, id: &ProductId) -> bool {
        self.cache.memory.contains_key(id)
    }
}

#[derive(Default)]
pub struct WebSaveStore {
    tickets: Tickets,
    #[cfg(target_arch = "wasm32")]
    db: browser::Database,
    #[cfg(not(target_arch = "wasm32"))]
    committed: BTreeMap<String, Vec<u8>>,
    #[cfg(not(target_arch = "wasm32"))]
    transactions: VecDeque<Transaction>,
}

impl WebSaveStore {
    pub fn poll(&self, ticket: TicketId) -> AssetTicket {
        self.tickets.poll(ticket)
    }
}

impl SaveStore for WebSaveStore {
    fn commit(&mut self, key: &str, bytes: &[u8]) -> TicketId {
        self.transact(key, Some(bytes))
    }

    fn load(&mut self, key: &str) -> TicketId {
        self.transact(key, None)
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct Transaction {
    ticket: TicketId,
    key: String,
    write: Option<Vec<u8>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl WebSaveStore {
    fn transact(&mut self, key: &str, write: Option<&[u8]>) -> TicketId {
        let ticket = self.tickets.allocate();
        self.transactions.push_back(Transaction {
            ticket,
            key: key.into(),
            write: write.map(<[u8]>::to_vec),
        });
        ticket
    }

    /// Deliver one transaction completion in submission order. An aborted
    /// transaction never publishes its staged value to a subsequent read.
    pub fn finish_next(&mut self, outcome: Result<(), PlatformError>) -> Option<TicketId> {
        let Transaction { ticket, key, write } = self.transactions.pop_front()?;
        let result = outcome.and_then(|()| match write {
            Some(bytes) => {
                self.committed.insert(key, bytes);
                Ok(Vec::new())
            }
            None => self
                .committed
                .get(&key)
                .cloned()
                .ok_or_else(|| PlatformError::Unavailable("missing save".into())),
        });
        self.tickets.complete(ticket, result);
        Some(ticket)
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use js_sys::{Promise, Uint8Array};
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;

    #[wasm_bindgen(module = "/web/storage_shim.js")]
    extern "C" {
        #[derive(Clone)]
        pub(super) type Cache;
        #[wasm_bindgen(js_name = createAssetCache)]
        fn create_cache() -> Cache;
        #[wasm_bindgen(method, structural, catch)]
        pub(super) async fn put(
            this: &Cache,
            id: &[u8],
            bytes: Uint8Array,
        ) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(method, structural, catch)]
        async fn get(this: &Cache, id: &[u8], refill: JsValue) -> Result<JsValue, JsValue>;

        type Saves;
        #[wasm_bindgen(js_name = openSaveStore)]
        fn open(name: &str) -> Promise;
        #[wasm_bindgen(method, structural, catch)]
        async fn commit(this: &Saves, key: &str, bytes: Uint8Array) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(method, structural, catch)]
        async fn load(this: &Saves, key: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(method, structural)]
        fn close(this: &Saves);
    }

    #[wasm_bindgen(inline_js = "
        export function refill(url) {
            return async () => {
                const response = await fetch(url, {cache: 'no-store'});
                if (!response.ok) throw new Error('Asset HTTP ' + response.status);
                return response.arrayBuffer();
            };
        }
    ")]
    extern "C" {
        fn refill(url: &str) -> JsValue;
    }

    pub(super) fn error(value: JsValue) -> PlatformError {
        let error = js_sys::Error::from(value);
        if error.name() == "QuotaExceededError" {
            return PlatformError::QuotaExceeded;
        }
        let message = error.message();
        if message == "SHA-256 mismatch" {
            PlatformError::DigestMismatch
        } else {
            PlatformError::Io(message.into())
        }
    }

    fn binary(value: JsValue) -> Result<Vec<u8>, PlatformError> {
        value
            .dyn_into::<Uint8Array>()
            .map(|bytes| bytes.to_vec())
            .map_err(|_| PlatformError::Unavailable("missing binary value".into()))
    }

    impl Default for Cache {
        fn default() -> Self {
            create_cache()
        }
    }

    impl WebAssetStore {
        /// The shim revalidates refills before OPFS writes, and retains the
        /// verified refill in memory when the browser evicted a previous entry.
        pub fn request_url(&self, id: ProductId, url: &str) -> TicketId {
            self.lookup(id, refill(url))
        }

        pub(super) fn lookup(&self, id: ProductId, refill: JsValue) -> TicketId {
            let cache = self.cache.clone();
            self.tickets.spawn(async move {
                let value = cache.get(&id.0, refill).await.map_err(error)?;
                verify(id, binary(value)?)
            })
        }
    }

    pub(super) struct Database(std::rc::Rc<Connection>);
    struct Connection(Promise);

    impl Default for Database {
        fn default() -> Self {
            Self(std::rc::Rc::new(Connection(open("strata"))))
        }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            let db = self.0.clone();
            wasm_bindgen_futures::spawn_local(async move {
                if let Ok(value) = JsFuture::from(db).await {
                    value.unchecked_into::<Saves>().close();
                }
            });
        }
    }

    impl WebSaveStore {
        pub fn open_named(name: &str) -> Self {
            Self {
                tickets: Tickets::default(),
                db: Database(std::rc::Rc::new(Connection(open(name)))),
            }
        }

        pub(super) fn transact(&self, key: &str, write: Option<&[u8]>) -> TicketId {
            let connection = self.db.0.clone();
            let key = key.to_owned();
            let write = write.map(Uint8Array::from);
            self.tickets.spawn(async move {
                let store = JsFuture::from(connection.0.clone())
                    .await
                    .map_err(error)?
                    .unchecked_into::<Saves>();
                match write {
                    Some(bytes) => {
                        store.commit(&key, bytes).await.map_err(error)?;
                        Ok(Vec::new())
                    }
                    None => binary(store.load(&key).await.map_err(error)?),
                }
            })
        }
    }
}
