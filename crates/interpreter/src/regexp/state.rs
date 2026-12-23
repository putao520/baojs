//! RegExp exec/test `lastIndex` + sticky (`y`) + global (`g`) state machine.
//!
//! Implements ES `RegExpBuiltinExec` state-mutation rules:
//! - non-global & non-sticky: start at 0, lastIndex untouched
//! - global or sticky: start at lastIndex (clamped; >len → reset to 0 + fail)
//! - sticky: match must begin exactly at the start position; no scanning forward
//! - on success with global/sticky: lastIndex = match end
//! - on failure with global/sticky: lastIndex = 0
//! @trace REQ-BAOJS-020 @trace REQ-BAOJS-004

use regress::{Match, Regex};

const SURROGATE_HIGH_START: u16 = 0xD800;
const SURROGATE_HIGH_END: u16 = 0xDBFF;
const SURROGATE_LOW_START: u16 = 0xDC00;
const SURROGATE_LOW_END: u16 = 0xDFFF;

fn is_high_surrogate(unit: u16) -> bool {
    (SURROGATE_HIGH_START..=SURROGATE_HIGH_END).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (SURROGATE_LOW_START..=SURROGATE_LOW_END).contains(&unit)
}

/// Mutable carrier for RegExp instance state. Only `last_index` is observable;
/// the rest is derived from flags owned by the `RegExp`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegExpState {
    last_index: usize,
}

impl RegExpState {
    pub fn new() -> Self {
        Self { last_index: 0 }
    }

    pub fn last_index(&self) -> usize {
        self.last_index
    }

    pub fn set_last_index(&mut self, value: usize) {
        self.last_index = value;
    }

    /// Drive one exec step. `unicode` selects Utf16Input (true) vs Ucs2Input
    /// (false); the caller owns this flag because regress does not expose it
    /// on `Regex`.
    pub fn exec(
        &mut self,
        re: &Regex,
        input: &[u16],
        sticky: bool,
        global: bool,
        unicode: bool,
    ) -> Option<MatchInfo> {
        let global_or_sticky = global || sticky;
        let len = input.len();

        // Determine start position per ES RegExpBuiltinExec.
        let mut start = if global_or_sticky {
            if self.last_index > len {
                self.last_index = 0;
                return None;
            }
            self.last_index
        } else {
            0
        };

        // ES RegExpExecInternal maps `lastIndex` to the code point index that
        // contains it when fullUnicode is active. A lastIndex landing between a
        // high and low surrogate therefore snaps back to that pair's start;
        // matching never begins at a trailing surrogate in unicode mode.
        if unicode
            && start > 0
            && start < len
            && is_high_surrogate(input[start - 1])
            && is_low_surrogate(input[start])
        {
            start -= 1;
        }

        // Run the matcher. Sticky uses the same entry point; we enforce the
        // exact-anchor requirement below.
        let candidate = if unicode {
            re.find_from_utf16(input, start).next()
        } else {
            re.find_from_ucs2(input, start).next()
        };

        match candidate {
            Some(m) => {
                // Sticky requires the match to begin exactly at start.
                if sticky && m.range().start != start {
                    if global_or_sticky {
                        self.last_index = 0;
                    }
                    return None;
                }
                let info = MatchInfo::from_match(&m);
                if global_or_sticky {
                    self.last_index = info.range.end;
                }
                Some(info)
            }
            None => {
                if global_or_sticky {
                    self.last_index = 0;
                }
                None
            }
        }
    }
}

/// Result of a successful RegExpBuiltinExec. Indices are in UTF-16 code units,
/// matching JS string indexing semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchInfo {
    pub range: std::ops::Range<usize>,
    pub captures: Vec<Option<std::ops::Range<usize>>>,
    pub named_groups: Vec<(String, Option<std::ops::Range<usize>>)>,
}

impl MatchInfo {
    pub fn from_match(m: &Match) -> Self {
        let named: Vec<(String, Option<std::ops::Range<usize>>)> = m
            .named_groups()
            .map(|(name, r)| (name.to_string(), r))
            .collect();
        Self {
            range: m.range(),
            captures: m.captures.clone(),
            named_groups: named,
        }
    }

    pub fn named_group_range(&self, name: &str) -> Option<std::ops::Range<usize>> {
        self.named_groups
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, r)| r.clone())
    }
}
