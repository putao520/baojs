//! ECMAScript strings are UTF-16 code-unit sequences; this type keeps that
//! representation exact for length, indexing and concatenation.
//!
//! @trace REQ-BAOJS-011 Tier-1 JIT stage B: strings are ropes. `concat` links
//! two strings in O(1); a chain deeper than [`MAX_ROPE_DEPTH`] flattens on
//! construction, and every other consumer observes the flattened UTF-16
//! slice through [`JsString::as_utf16`] (lazily computed once and cached in
//! the rope cell).

use std::cell::OnceCell;
use std::rc::Rc;

/// Maximum rope depth before `concat` materialises a flat copy.
const MAX_ROPE_DEPTH: u32 = 64;

enum StrCell {
    Flat(Vec<u16>),
    Rope {
        left: JsString,
        right: JsString,
        len: usize,
        depth: u32,
        flat: OnceCell<Vec<u16>>,
    },
}

#[derive(Clone)]
pub struct JsString(Rc<StrCell>);

impl JsString {
    pub fn from_str(value: &str) -> Self {
        Self(Rc::new(StrCell::Flat(
            value.encode_utf16().collect::<Vec<_>>(),
        )))
    }

    pub fn from_utf16(units: &[u16]) -> Self {
        Self(Rc::new(StrCell::Flat(units.to_vec())))
    }

    pub fn from_code_unit(unit: u16) -> Self {
        Self(Rc::new(StrCell::Flat(vec![unit])))
    }

    pub fn as_utf16(&self) -> &[u16] {
        match &*self.0 {
            StrCell::Flat(units) => units,
            StrCell::Rope {
                left,
                right,
                len,
                flat,
                ..
            } => flat
                .get_or_init(|| {
                    let mut units = Vec::with_capacity(*len);
                    units.extend_from_slice(left.as_utf16());
                    units.extend_from_slice(right.as_utf16());
                    units
                })
                .as_slice(),
        }
    }

    pub fn len(&self) -> usize {
        match &*self.0 {
            StrCell::Flat(units) => units.len(),
            StrCell::Rope { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// @trace REQ-BAOJS-042 in-place tail append for uniquely-owned flat
    /// strings (stage C design D7). If `self` is the sole owner of a `Flat`
    /// buffer and has spare capacity, appends `other`'s UTF-16 units directly.
    /// Returns `Some(appended)` on success, `None` when the fast path is not
    /// safe (shared owner, rope, or zero spare capacity).
    pub fn try_append_in_place(this: &Self, other: &Self) -> Option<Self> {
        // Only attempt when `this` is uniquely owned.
        if Rc::strong_count(&this.0) != 1 {
            return None;
        }
        let other_units = other.as_utf16();
        if other_units.is_empty() {
            return Some(this.clone());
        }
        // Need mutable access to the inner cell.
        let ptr = Rc::as_ptr(&this.0) as *mut StrCell;
        // SAFETY: we verified unique ownership above; no other Rc alias.
        let cell = unsafe { &mut *ptr };
        match cell {
            StrCell::Flat(buf) => {
                if buf.capacity() - buf.len() < other_units.len() {
                    // Reserve a little headroom to amortise future appends.
                    let extra = other_units.len().max(32);
                    buf.reserve(extra);
                }
                buf.extend_from_slice(other_units);
                Some(this.clone())
            }
            StrCell::Rope { .. } => None,
        }
    }

    pub fn concat(&self, other: &Self) -> Self {
        if self.is_empty() {
            return other.clone();
        }
        if other.is_empty() {
            return self.clone();
        }
        // Stage C D7: if left is uniquely-owned flat, try in-place append.
        if let Some(result) = Self::try_append_in_place(self, other) {
            return result;
        }
        let len = self.len() + other.len();
        let depth = match (&*self.0, &*other.0) {
            (StrCell::Rope { depth: l, .. }, StrCell::Rope { depth: r, .. }) => {
                l.max(r).saturating_add(1)
            }
            (StrCell::Rope { depth, .. }, _) | (_, StrCell::Rope { depth, .. }) => {
                depth.saturating_add(1)
            }
            _ => 1,
        };
        if depth > MAX_ROPE_DEPTH {
            let mut units = Vec::with_capacity(len);
            units.extend_from_slice(self.as_utf16());
            units.extend_from_slice(other.as_utf16());
            return Self(Rc::new(StrCell::Flat(units)));
        }
        Self(Rc::new(StrCell::Rope {
            left: self.clone(),
            right: other.clone(),
            len,
            depth,
            flat: OnceCell::new(),
        }))
    }

    pub fn to_lossy_string(&self) -> String {
        String::from_utf16_lossy(self.as_utf16())
    }

    /// Canonical array index: `0`, or digits without leading zeroes, at most
    /// 2^32 - 2. Anything else is a named property.
    pub fn array_index(&self) -> Option<u32> {
        let units = self.as_utf16();
        if units.is_empty() {
            return None;
        }
        if units[0] == u16::from(b'0') {
            return (units.len() == 1).then_some(0);
        }
        let mut value: u64 = 0;
        for &unit in units.iter() {
            if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
                return None;
            }
            value = value * 10 + u64::from(unit - u16::from(b'0'));
            if value > 4_294_967_294 {
                return None;
            }
        }
        u32::try_from(value).ok()
    }
}

impl PartialEq for JsString {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || self.as_utf16() == other.as_utf16()
    }
}

impl Eq for JsString {}

impl std::hash::Hash for JsString {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_utf16().hash(state);
    }
}

impl std::fmt::Debug for JsString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.to_lossy_string())
    }
}

impl std::fmt::Display for JsString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_lossy_string())
    }
}

#[cfg(test)]
mod tests {
    use super::JsString;

    #[test]
    fn length_counts_utf16_units() {
        assert_eq!(JsString::from_str("abc").len(), 3);
        assert_eq!(JsString::from_str("😀").len(), 2);
    }

    #[test]
    fn array_indices_are_canonical() {
        assert_eq!(JsString::from_str("0").array_index(), Some(0));
        assert_eq!(JsString::from_str("42").array_index(), Some(42));
        assert_eq!(JsString::from_str("042").array_index(), None);
        assert_eq!(JsString::from_str("4294967295").array_index(), None);
    }

    #[test]
    fn concat_rope_equals_flattened_content() {
        let mut s = JsString::from_str("");
        for _ in 0..100 {
            s = s.concat(&JsString::from_str("ab"));
        }
        assert_eq!(s.len(), 200);
        assert_eq!(s.to_lossy_string(), "ab".repeat(100));
        assert_eq!(s, JsString::from_str(&"ab".repeat(100)));
    }
}
