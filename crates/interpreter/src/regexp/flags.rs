//! RegExp flag parsing & validation (ES2020+ surface: d/g/i/m/s/u/v/y).
//!
//! `g`, `y` and `d` are host-layer state flags: `g`=global, `y`=sticky,
//! `d`=hasIndices. They are validated here and consumed by the host state
//! machine; regress itself does not interpret them (`Flags::new` silently
//! skips unknown letters and only maps i/m/s/u/v).
//!
//! Validation rules (ES `RegExpInitialize` / `[+U] Pattern :: Disjunction`
//! flag grammar):
//! - unknown flag letter → SyntaxError
//! - duplicate flag letter → SyntaxError
//! - `u` and `v` mutually exclusive → SyntaxError
//! @trace REQ-BAOJS-020 @trace REQ-BAOJS-004

use regress::Flags as RegressFlags;

/// Validated RegExp flags. `RegExpFlags` stores each ES flag as a bool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RegExpFlags {
    pub has_indices: bool,
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub unicode_sets: bool,
    pub sticky: bool,
}

impl RegExpFlags {
    /// Project onto regress flags. Only i/m/s/u/v are regress-visible;
    /// d/g/y stay host-side.
    ///
    /// `v` implies full Unicode mode in ES (unlike regress's flag struct, which
    /// keeps the two booleans independent). Setting both ensures case folding
    /// and code-point decoding follow Unicode rules for v-mode patterns; the
    /// parser still takes its class-set branch first because that branch is
    /// keyed on `unicode_sets`.
    pub fn to_regress_flags(self) -> RegressFlags {
        RegressFlags {
            icase: self.ignore_case,
            multiline: self.multiline,
            dot_all: self.dot_all,
            no_opt: false,
            unicode: self.unicode || self.unicode_sets,
            unicode_sets: self.unicode_sets,
        }
    }

    /// Canonical flag string in ES source order (d g i m s u v y) as used by
    /// `RegExp.prototype.flags` getter semantics.
    pub fn canonical_string(self) -> String {
        let mut out = String::new();
        if self.has_indices {
            out.push('d');
        }
        if self.global {
            out.push('g');
        }
        if self.ignore_case {
            out.push('i');
        }
        if self.multiline {
            out.push('m');
        }
        if self.dot_all {
            out.push('s');
        }
        if self.unicode {
            out.push('u');
        }
        if self.unicode_sets {
            out.push('v');
        }
        if self.sticky {
            out.push('y');
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagValidationError {
    UnknownFlag(char),
    DuplicateFlag(char),
    /// `u` and `v` cannot appear together.
    UnicodeAndUnicodeSets,
}

impl FlagValidationError {
    pub fn message(self) -> String {
        match self {
            Self::UnknownFlag(c) => format!("Invalid regular expression flags: unknown flag {c:?}"),
            Self::DuplicateFlag(c) => format!("Invalid regular expression flags: duplicate {c:?}"),
            Self::UnicodeAndUnicodeSets => {
                "Invalid regular expression flags: u and v cannot be combined".to_string()
            }
        }
    }
}

/// Parse and validate a raw flag string. Order is preserved for validation
/// (duplicate detection) but not for output.
pub fn parse_flags(raw: &str) -> Result<RegExpFlags, FlagValidationError> {
    let mut flags = RegExpFlags::default();
    for c in raw.chars() {
        match c {
            'd' => set_or_dup(&mut flags.has_indices, c)?,
            'g' => set_or_dup(&mut flags.global, c)?,
            'i' => set_or_dup(&mut flags.ignore_case, c)?,
            'm' => set_or_dup(&mut flags.multiline, c)?,
            's' => set_or_dup(&mut flags.dot_all, c)?,
            'u' => set_or_dup(&mut flags.unicode, c)?,
            'v' => set_or_dup(&mut flags.unicode_sets, c)?,
            'y' => set_or_dup(&mut flags.sticky, c)?,
            other => return Err(FlagValidationError::UnknownFlag(other)),
        }
    }
    if flags.unicode && flags.unicode_sets {
        return Err(FlagValidationError::UnicodeAndUnicodeSets);
    }
    Ok(flags)
}

fn set_or_dup(slot: &mut bool, c: char) -> Result<(), FlagValidationError> {
    if *slot {
        return Err(FlagValidationError::DuplicateFlag(c));
    }
    *slot = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_known_flags() {
        // u and v are mutually exclusive, so exercise each separately.
        let f = parse_flags("dgimsy").unwrap();
        assert!(f.has_indices);
        assert!(f.global);
        assert!(f.ignore_case);
        assert!(f.multiline);
        assert!(f.dot_all);
        assert!(f.sticky);
        assert!(!f.unicode);
        assert!(!f.unicode_sets);

        let u = parse_flags("u").unwrap();
        assert!(u.unicode);
        assert!(!u.unicode_sets);

        let v = parse_flags("v").unwrap();
        assert!(v.unicode_sets);
        assert!(!v.unicode);
    }

    #[test]
    fn rejects_u_v_combination() {
        assert_eq!(
            parse_flags("uv"),
            Err(FlagValidationError::UnicodeAndUnicodeSets)
        );
    }

    #[test]
    fn rejects_duplicate() {
        assert_eq!(
            parse_flags("gg"),
            Err(FlagValidationError::DuplicateFlag('g'))
        );
    }

    #[test]
    fn rejects_unknown() {
        assert_eq!(parse_flags("z"), Err(FlagValidationError::UnknownFlag('z')));
    }

    #[test]
    fn canonical_order() {
        let f = parse_flags("ygim").unwrap();
        assert_eq!(f.canonical_string(), "gimy");
    }
}
