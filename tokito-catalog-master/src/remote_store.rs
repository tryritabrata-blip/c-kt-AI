//! In-memory LRU symbol store — the UI's ephemeral cache in front of a remote
//! [`CatalogGrounding`] backend.
//!
//! De-bundling (#149) removes the 26 MB local `symbols.sqlite`; symbols are
//! fetched from the hosted server on demand. This store caches the **full
//! resolved geometry** ([`ResolvedSymbol`] — body graphics + pins) so the
//! canvas renders straight from memory after the first fetch, without
//! re-hitting the network every frame.
//!
//! **Ephemeral by design** — the cache lives only for the app session and is
//! dropped on shutdown (no disk layer, no bundled seed). Every launch starts
//! cold and re-fetches as symbols are placed.
//!
//! The canvas render path is synchronous (egui, per-frame), so [`get`] never
//! blocks: a cache hit returns the geometry immediately; a miss kicks off a
//! background fetch (via the supplied tokio runtime) and returns `None` so the
//! caller can paint a placeholder, then fires the `on_ready` repaint hook when
//! the symbol lands.

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use lru::LruCache;
use tokio::runtime::Handle;

use crate::{CatalogError, CatalogGrounding, ResolvedSymbol, SymbolRef};

/// Default LRU capacity — generous for a single schematic's symbol set while
/// staying bounded so a long session can't grow unbounded.
pub const DEFAULT_CAPACITY: usize = 512;

type Cache = Arc<Mutex<LruCache<String, Arc<ResolvedSymbol>>>>;

/// Ephemeral, bounded LRU cache of resolved symbols in front of a remote
/// catalog backend. Cheap to clone — all state is behind `Arc`.
#[derive(Clone)]
pub struct RemoteSymbolStore {
    backend: Arc<dyn CatalogGrounding>,
    rt: Handle,
    cache: Cache,
    inflight: Arc<Mutex<HashSet<String>>>,
    on_ready: Arc<dyn Fn() + Send + Sync>,
}

impl RemoteSymbolStore {
    /// Build a store over `backend`, spawning background fetches on `rt`.
    pub fn new(backend: Arc<dyn CatalogGrounding>, rt: Handle, capacity: usize) -> Self {
        Self::with_repaint(backend, rt, capacity, Arc::new(|| {}))
    }

    /// As [`new`], with a repaint hook invoked (on the runtime thread) each
    /// time a background fetch lands a symbol — wire it to
    /// `egui::Context::request_repaint` so the canvas redraws once geometry
    /// arrives.
    pub fn with_repaint(
        backend: Arc<dyn CatalogGrounding>,
        rt: Handle,
        capacity: usize,
        on_ready: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("capacity >= 1");
        Self {
            backend,
            rt,
            cache: Arc::new(Mutex::new(LruCache::new(cap))),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            on_ready,
        }
    }

    fn key(lib: &str, name: &str) -> String {
        format!("{lib}:{name}")
    }

    /// Non-blocking lookup for the render path. Returns the cached geometry on
    /// a hit (refreshing its LRU recency); on a miss, spawns a background fetch
    /// and returns `None` so the caller paints a placeholder this frame.
    pub fn get(&self, lib: &str, name: &str) -> Option<Arc<ResolvedSymbol>> {
        let key = Self::key(lib, name);
        if let Some(sym) = self.cache.lock().unwrap().get(&key).cloned() {
            return Some(sym);
        }
        self.spawn_fetch(lib.to_string(), name.to_string(), key);
        None
    }

    /// True if `lib:name` is already cached (does **not** trigger a fetch or
    /// touch recency).
    pub fn contains(&self, lib: &str, name: &str) -> bool {
        self.cache.lock().unwrap().contains(&Self::key(lib, name))
    }

    /// Number of symbols currently cached.
    pub fn len(&self) -> usize {
        self.cache.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of background fetches currently in flight. The UI nudges a
    /// repaint while this is `> 0` so symbols appear as they land (since the
    /// default `on_ready` hook is a no-op).
    pub fn pending(&self) -> usize {
        self.inflight.lock().unwrap().len()
    }

    /// Blocking symbol search for the (occasional, user-initiated) Place-panel
    /// query. Runs on the store's runtime — call only from a non-runtime thread
    /// (the egui UI thread), and never per-frame: search on submit, cache the
    /// result. Returns `[]` on error or empty query.
    pub fn search_blocking(&self, query: &str, limit: u32) -> Vec<SymbolRef> {
        let q = query.trim();
        if q.is_empty() {
            return vec![];
        }
        self.rt
            .block_on(self.backend.search_symbols(q, limit, None))
            .unwrap_or_default()
    }

    /// Blocking total symbol count (sum of per-library sizes). Best-effort —
    /// `0` on error. Call lazily, not at startup (it's a network round-trip).
    pub fn library_size_blocking(&self) -> usize {
        self.rt
            .block_on(self.backend.list_libraries())
            .map(|libs| libs.iter().map(|l| l.symbol_count as usize).sum())
            .unwrap_or(0)
    }

    /// Blocking symbol resolve for user-triggered operations that need a
    /// complete artifact before returning (save/export/backup). Do not call
    /// this from per-frame paint paths.
    pub fn resolve_blocking(
        &self,
        lib: &str,
        name: &str,
    ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
        self.rt.block_on(self.resolve(lib, name))
    }

    fn spawn_fetch(&self, lib: String, name: String, key: String) {
        // De-dupe concurrent fetches for the same symbol — if another fetch is
        // already in flight, skip.
        if !self.inflight.lock().unwrap().insert(key) {
            return;
        }
        let this = self.clone();
        self.rt.spawn(async move {
            let _ = this.resolve(&lib, &name).await;
        });
    }

    /// Await-able resolve: cache hit, else fetch from the backend, cache the
    /// **full geometry**, and fire the repaint hook. Used by [`get`]'s
    /// background task and directly by callers already in an async context.
    pub async fn resolve(
        &self,
        lib: &str,
        name: &str,
    ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
        let key = Self::key(lib, name);
        if let Some(sym) = self.cache.lock().unwrap().get(&key).cloned() {
            return Ok(Some(sym));
        }
        let fetched = self.backend.get_symbol(lib, name).await;
        // Clear in-flight regardless of outcome so a failed fetch can retry.
        self.inflight.lock().unwrap().remove(&key);
        match fetched {
            Ok(Some(sym)) => {
                self.cache.lock().unwrap().put(key, sym.clone());
                (self.on_ready)();
                Ok(Some(sym))
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Backend, LibInfo, SymbolBody, SymbolRef};
    use async_trait::async_trait;
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Backend that returns a stub symbol and counts `get_symbol` calls, so a
    /// test can assert the cache prevents re-fetches.
    struct CountingBackend {
        calls: Arc<AtomicUsize>,
    }

    fn stub_symbol(lib: &str, name: &str) -> ResolvedSymbol {
        ResolvedSymbol {
            lib: lib.into(),
            name: name.into(),
            ref_des: "U".into(),
            description: String::new(),
            keywords: String::new(),
            fp_filters: String::new(),
            datasheet: String::new(),
            footprint: String::new(),
            parent: None,
            body: SymbolBody {
                pins: vec![],
                graphics: vec![],
                units: vec![],
                props_layout: vec![],
                flags: Default::default(),
            },
            tokito_sym: None,
        }
    }

    #[async_trait]
    impl CatalogGrounding for CountingBackend {
        async fn search_symbols(
            &self,
            _q: &str,
            _l: u32,
            _f: Option<&str>,
        ) -> Result<Vec<SymbolRef>, CatalogError> {
            Ok(vec![])
        }
        async fn get_symbol(
            &self,
            lib: &str,
            name: &str,
        ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(Arc::new(stub_symbol(lib, name))))
        }
        async fn list_libraries(&self) -> Result<Vec<LibInfo>, CatalogError> {
            Ok(vec![])
        }
        async fn find_compatible(
            &self,
            _m: &str,
            _c: &Value,
        ) -> Result<Vec<SymbolRef>, CatalogError> {
            Ok(vec![])
        }
        fn backend_kind(&self) -> Backend {
            Backend::Remote
        }
    }

    fn store(capacity: usize) -> (RemoteSymbolStore, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let backend = Arc::new(CountingBackend {
            calls: calls.clone(),
        });
        let store = RemoteSymbolStore::new(backend, Handle::current(), capacity);
        (store, calls)
    }

    #[tokio::test]
    async fn resolve_caches_and_dedupes_fetches() {
        let (s, calls) = store(8);
        let a = s.resolve("Device", "R").await.unwrap().unwrap();
        assert_eq!(a.name, "R");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Second resolve is a cache hit — no extra backend call.
        let b = s.resolve("Device", "R").await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(s.contains("Device", "R"));
        assert_eq!(s.len(), 1);
    }

    #[tokio::test]
    async fn lru_evicts_beyond_capacity() {
        let (s, _) = store(2);
        s.resolve("Device", "R").await.unwrap();
        s.resolve("Device", "C").await.unwrap();
        s.resolve("Device", "L").await.unwrap(); // evicts the oldest (R)
        assert_eq!(s.len(), 2);
        assert!(!s.contains("Device", "R"));
        assert!(s.contains("Device", "C"));
        assert!(s.contains("Device", "L"));
    }

    #[tokio::test]
    async fn get_is_nonblocking_then_caches() {
        let (s, calls) = store(8);
        // First call misses and returns immediately while a background fetch runs.
        assert!(s.get("Device", "R").is_none());
        // Drive the spawned fetch to completion.
        for _ in 0..50 {
            if s.contains("Device", "R") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            s.contains("Device", "R"),
            "background fetch should have cached"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Now `get` is a synchronous hit.
        assert!(s.get("Device", "R").is_some());
    }

    #[test]
    fn resolve_blocking_caches_symbol_for_non_async_callers() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let backend = Arc::new(CountingBackend {
            calls: calls.clone(),
        });
        let store = RemoteSymbolStore::new(backend, rt.handle().clone(), 8);

        let sym = store
            .resolve_blocking("Device", "R")
            .expect("blocking resolve ok")
            .expect("symbol present");

        assert_eq!(sym.name, "R");
        assert!(store.contains("Device", "R"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(rt);
    }
}
