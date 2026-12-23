//! ECMAScript strings are UTF-16 code-unit sequences; this type keeps that
//! representation exact for length, indexing and concatenation.

use std::rc::Rc;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct JsString(Rc<[u16]>);

impl JsString {
    pub fn from_str(value: &str) -> Self {
        Self(value.encode_utf16().collect::<Vec<_>>().into())
    }

    pub fn from_utf16(units: &[u16]) -> Self {
        Self(units.to_vec().into())
    }

    pub fn from_code_unit(unit: u16) -> Self {
        Self(vec![unit].into())
    }

    pub fn as_utf16(&self) -> &[u16] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn concat(&self, other: &Self) -> Self {
        let mut units = Vec::with_capacity(self.0.len() + other.0.len());
        units.extend_from_slice(&self.0);
        units.extend_from_slice(&other.0);
        Self(units.into())
    }

    pub fn to_lossy_string(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }

    /// Canonical array index: `0`, or digits without leading zeroes, at most
    /// 2^32 - 2. Anything else is a named property.
    pub fn array_index(&self) -> Option<u32> {
        if self.0.is_empty() {
            return None;
        }
        if self.0[0] == u16::from(b'0') {
            return (self.0.len() == 1).then_some(0);
        }
        let mut value: u64 = 0;
        for &unit in self.0.iter() {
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
}
