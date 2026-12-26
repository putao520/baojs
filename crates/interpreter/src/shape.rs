//! @trace REQ-BAOJS-042 shape (hidden class) model for JIT inline caches.
//!
//! A [`Shape`] is the immutable description of an object's own data-property
//! key sequence: `keys[i]` is the key stored in `JsObject::slots[i]` and
//! `index` maps each key to its slot offset. Shapes form a parent-linked
//! transition tree: adding a new property moves an object to the child shape
//! of its current shape, and sibling objects that add the same key at the
//! same point share the identical `Rc<Shape>` (pointer identity is the IC
//! guard). A shape with id 0 is the dictionary shape: objects that left the
//! transition tree keep no inline slots and `properties` is their only truth.
//!
//! Every new shape and every invalidation advances the global monotonic
//! [`epoch`]; JIT inline caches snapshot the epoch plus a shape id and
//! re-check on mismatch.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::object::{PropertyKey, PropertyMap};

/// Identity of the dictionary shape (no transition tree, no inline slots).
pub const DICTIONARY_SHAPE_ID: u32 = 0;
/// Identity of the empty root shape every fresh object starts from.
pub const ROOT_SHAPE_ID: u32 = 1;

/// Shared reference to a shape descriptor.
pub type ShapeRef = Rc<Shape>;

thread_local! {
    static NEXT_SHAPE_ID: Cell<u32> = Cell::new(2);
    static ROOT_SHAPE: RefCell<Option<ShapeRef>> = RefCell::new(None);
    static DICTIONARY_SHAPE: RefCell<Option<ShapeRef>> = RefCell::new(None);
}

static SHAPE_EPOCH: AtomicU32 = AtomicU32::new(0);

/// Current value of the global shape-mutation epoch.
pub fn epoch() -> u32 {
    SHAPE_EPOCH.load(Ordering::Relaxed)
}

/// Advances the global shape-mutation epoch and returns the new value.
pub fn bump_shape_epoch() -> u32 {
    SHAPE_EPOCH.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
}

/// @trace REQ-BAOJS-042 stable address of the monotonic shape epoch for the
/// CLIF JIT inline guards (read as a `u32` by generated code).
pub fn epoch_addr() -> *const u32 {
    &SHAPE_EPOCH as *const AtomicU32 as *const u32
}

fn next_shape_id() -> u32 {
    NEXT_SHAPE_ID.with(|next| {
        let id = next.get();
        next.set(id.checked_add(1).expect("shape id space exhausted"));
        id
    })
}

/// @trace REQ-BAOJS-042 immutable hidden-class descriptor.
#[derive(Clone)]
pub struct Shape {
    /// Shape identity: 0 = dictionary, 1 = root, >= 2 = transition children.
    pub id: u32,
    /// Shape this one was derived from by adding one property key.
    pub parent: Option<ShapeRef>,
    /// Property keys in slot order; `keys[i]` lives in `JsObject::slots[i]`.
    pub keys: Vec<PropertyKey>,
    /// Key to slot-offset map (offset is an index into `keys`).
    pub index: PropertyMap<u32>,
    /// Cached child shapes keyed by the property key that was added.
    pub(crate) transitions: RefCell<PropertyMap<ShapeRef>>,
    /// Weak self handle so an existing-key transition can return the
    /// identical `Rc<Shape>` without a cyclic strong edge.
    self_ref: RefCell<Weak<Shape>>,
}

impl std::fmt::Debug for Shape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately does not walk `parent`/`transitions`: the transition
        // tree is cyclic and a derived Debug would recurse forever.
        f.debug_struct("Shape")
            .field("id", &self.id)
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl Shape {
    /// The empty root shape (id = 1) every newly allocated object starts with.
    pub fn root() -> ShapeRef {
        ROOT_SHAPE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(root) = slot.as_ref() {
                return root.clone();
            }
            let root = Rc::new_cyclic(|weak| Shape {
                id: ROOT_SHAPE_ID,
                parent: None,
                keys: Vec::new(),
                index: PropertyMap::default(),
                transitions: RefCell::new(PropertyMap::default()),
                self_ref: RefCell::new(weak.clone()),
            });
            *slot = Some(root.clone());
            root
        })
    }

    /// The dictionary shape (id = 0): no keys, no inline slots.
    pub fn dictionary() -> ShapeRef {
        DICTIONARY_SHAPE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(dictionary) = slot.as_ref() {
                return dictionary.clone();
            }
            let dictionary = Rc::new_cyclic(|weak| Shape {
                id: DICTIONARY_SHAPE_ID,
                parent: None,
                keys: Vec::new(),
                index: PropertyMap::default(),
                transitions: RefCell::new(PropertyMap::default()),
                self_ref: RefCell::new(weak.clone()),
            });
            *slot = Some(dictionary.clone());
            dictionary
        })
    }

    /// Whether this is the dictionary shape (id = 0).
    pub fn is_dictionary(&self) -> bool {
        self.id == DICTIONARY_SHAPE_ID
    }

    /// The shape that additionally contains `key`.
    ///
    /// A key already present in this shape returns this same `Rc<Shape>`; a
    /// key present in the transition cache returns the cached child; a new key
    /// creates (and caches) a child shape and advances the global epoch.
    pub fn transition(&self, key: &PropertyKey) -> ShapeRef {
        if self.index.contains_key(key) {
            return self
                .self_ref
                .borrow()
                .upgrade()
                .expect("transition receiver shape must be Rc-owned");
        }
        let cached = self.transitions.borrow().get(key).cloned();
        if let Some(cached) = cached {
            return cached;
        }
        let parent = self
            .self_ref
            .borrow()
            .upgrade()
            .expect("transition receiver shape must be Rc-owned");
        let offset = u32::try_from(self.keys.len()).expect("shape key offset exceeded u32::MAX");
        let mut keys = self.keys.clone();
        keys.push(key.clone());
        let mut index = self.index.clone();
        index.insert(key.clone(), offset);
        let child = Rc::new_cyclic(|weak| Shape {
            id: next_shape_id(),
            parent: Some(parent),
            keys,
            index,
            transitions: RefCell::new(PropertyMap::default()),
            self_ref: RefCell::new(weak.clone()),
        });
        self.transitions
            .borrow_mut()
            .insert(key.clone(), child.clone());
        bump_shape_epoch();
        child
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_deduplicates_and_shares_identity() {
        let root = Shape::root();
        let key = PropertyKey::from_str("shared-key");
        let first = root.transition(&key);
        let second = root.transition(&key);
        assert!(Rc::ptr_eq(&first, &second));
        assert_eq!(first.id, second.id);
        assert!(first.id >= 2);
        assert_ne!(first.id, ROOT_SHAPE_ID);
        assert_ne!(first.id, DICTIONARY_SHAPE_ID);
        assert_eq!(first.keys.len(), 1);
        assert_eq!(first.index.get(&key), Some(&0));
        assert!(first.parent.as_ref().is_some_and(|p| Rc::ptr_eq(p, &root)));
        // Re-transitioning to a key the shape already has returns the same Rc.
        let same = first.transition(&key);
        assert!(Rc::ptr_eq(&first, &same));
        // Cache hit on a fresh shape lookup still yields the identical child.
        let from_cache = Shape::root().transition(&key);
        assert!(Rc::ptr_eq(&first, &from_cache));
        assert!(root.transitions.borrow().contains_key(&key));
    }

    #[test]
    fn shape_ids_are_unique_per_child() {
        let root = Shape::root();
        let a_key = PropertyKey::from_str("id-a");
        let b_key = PropertyKey::from_str("id-b");
        let a = root.transition(&a_key);
        let b = root.transition(&b_key);
        assert_ne!(a.id, b.id);
        assert_ne!(a.id, root.id);
        assert_ne!(b.id, root.id);
        let c = a.transition(&PropertyKey::from_str("id-c"));
        assert_ne!(c.id, a.id);
        assert_ne!(c.id, b.id);
        assert_eq!(c.keys.len(), 2);
        assert_eq!(c.index.get(&PropertyKey::from_str("id-c")), Some(&1));
        assert_eq!(c.index.get(&a_key), Some(&0));
    }

    #[test]
    fn transition_bumps_epoch_for_new_children() {
        let root = Shape::root();
        let before = epoch();
        let _child = root.transition(&PropertyKey::from_str("epoch-new"));
        assert!(epoch() > before);
        let before_bump = epoch();
        let _next = bump_shape_epoch();
        assert!(epoch() > before_bump);
    }

    #[test]
    fn dictionary_shape_is_marked_and_distinct() {
        let dictionary = Shape::dictionary();
        assert!(dictionary.is_dictionary());
        assert_eq!(dictionary.id, DICTIONARY_SHAPE_ID);
        assert!(dictionary.keys.is_empty());
        assert!(dictionary.parent.is_none());
        assert!(Rc::ptr_eq(&dictionary, &Shape::dictionary()));
        let root = Shape::root();
        assert!(!root.is_dictionary());
        assert_eq!(root.id, ROOT_SHAPE_ID);
        assert!(Rc::ptr_eq(&root, &Shape::root()));
        let child = root.transition(&PropertyKey::from_str("dict-child"));
        assert!(!child.is_dictionary());
    }
}
