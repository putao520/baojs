//! External-root registry for JIT-held `Value`s.
//!
//! @trace REQ-BAOJS-011 GC contract: JIT held values are external roots.
//!
//! The GC is trial-deletion mark-sweep over `Rc` (see `crate::gc`). Any
//! genuine `Rc` clone held by JIT code raises the node's strong count and
//! therefore counts as an external root — no stack map is required for
//! soundness. This registry is the **explicit** root set: values that native
//! code holds outside the interpreter frame's register array (e.g. a future
//! Tier-2 helper's temporaries across an allocation) are registered here so
//! `Vm`'s `GcRoot::enumerate_roots` can visit them.
//!
//! # Invariant
//!
//! Only genuine `T::clone` handles may be registered. Bit-copying a handle
//! would leave the refcount unchanged and let the collector free a live node —
//! forbidden by the REQ-BAOJS-011 contract. The registry is generic over `T`
//! so it can be unit-tested with a stub type; the interpreter instantiates it
//! as `JitRootSet<Value>` (Tier-1 v1 itself registers nothing: native code
//! never outlives a call and never holds a `Value` across a collection).

use std::sync::Mutex;

/// A registry of values held by the JIT tier across GC safepoints.
#[derive(Debug)]
pub struct JitRootSet<T> {
    roots: Mutex<Vec<T>>,
}

impl<T> Default for JitRootSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> JitRootSet<T> {
    /// Empty registry.
    pub fn new() -> Self {
        Self {
            roots: Mutex::new(Vec::new()),
        }
    }

    /// Register a value that must survive the next collection. The caller must
    /// pass a genuine `T::clone` (see module-level invariant).
    pub fn register(&self, value: T) {
        self.roots
            .lock()
            .expect("jit root registry mutex poisoned")
            .push(value);
    }

    /// Drop all registered roots. Call after the JIT returned to the
    /// interpreter (the interpreter frame then owns the values again).
    pub fn clear(&self) {
        self.roots
            .lock()
            .expect("jit root registry mutex poisoned")
            .clear();
    }

    /// Number of currently registered roots.
    pub fn len(&self) -> usize {
        self.roots
            .lock()
            .expect("jit root registry mutex poisoned")
            .len()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Visit every registered root. Used by `Vm::enumerate_roots` to feed the
    /// trial-deletion collector.
    pub fn visit<F>(&self, mut visitor: F)
    where
        F: FnMut(&T),
    {
        let guard = self.roots.lock().expect("jit root registry mutex poisoned");
        for root in guard.iter() {
            visitor(root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Debug)]
    struct Tracked(u32);

    static DROP_COUNT: AtomicUsize = AtomicUsize::new(0);

    impl Drop for Tracked {
        fn drop(&mut self) {
            DROP_COUNT.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn register_visit_and_clear() {
        DROP_COUNT.store(0, Ordering::SeqCst);
        let set = JitRootSet::<Tracked>::new();
        set.register(Tracked(1));
        set.register(Tracked(2));
        assert_eq!(set.len(), 2);

        let mut seen = Vec::new();
        set.visit(|value| seen.push(value.0));
        assert_eq!(seen, vec![1, 2]);

        set.clear();
        assert!(set.is_empty());
        // clear() drops the owned values.
        assert_eq!(DROP_COUNT.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn empty_registry_visits_nothing() {
        let set = JitRootSet::<Tracked>::new();
        let mut seen = 0usize;
        set.visit(|_| seen += 1);
        assert_eq!(seen, 0);
        assert!(set.is_empty());
    }

    #[test]
    fn default_matches_new() {
        let a = JitRootSet::<Tracked>::default();
        let b = JitRootSet::<Tracked>::new();
        assert!(a.is_empty() && b.is_empty());
    }
}
