//! ECMAScript RegExp execution core backed by `regress =0.12.0(utf16)`.
//!
//! This module owns:
//! - flag parsing & validation (duplicate / unknown / illegal combinations → SyntaxError)
//! - `lastIndex` + sticky (`y`) + global (`g`) state machine for `exec` / `test`
//! - match result projection (indices in UTF-16 code units, named groups)
//!
//! ES semantic heavy lifting (lookbehind, backreferences, named captures,
//! Unicode property escapes, unicodeSets) is delegated entirely to regress;
//! this layer never re-implements regex syntax or matching.
//! @trace REQ-BAOJS-020 @trace REQ-BAOJS-004

mod flags;
mod state;

pub use flags::{FlagValidationError, RegExpFlags, parse_flags};
pub use state::{MatchInfo, RegExpState};

use crate::error::JsError;
use crate::string::JsString;
use regress::Regex;

/// Compiled RegExp artifact. Owns the regress program plus validated flags.
/// Construction fails with `SyntaxError` for illegal flag sets or malformed
/// patterns; callers must surface the error as an ES SyntaxError.
#[derive(Debug, Clone)]
pub struct RegExp {
    pattern: JsString,
    flags: RegExpFlags,
    inner: Regex,
}

impl RegExp {
    /// @trace REQ-BAOJS-004 whether the instance reads/writes `lastIndex`
    /// (global or sticky; §21.2.3.2.1 step 9).
    pub fn global_or_sticky(&self) -> bool {
        self.flags.global || self.flags.sticky
    }

    /// @trace REQ-BAOJS-004 one match starting exactly at `start` (used by the
    /// `sticky`-aware built-in exec); returns the match info without touching
    /// any external state.
    pub fn exec_at(&self, input: &[u16], start: usize) -> Option<MatchInfo> {
        let mut state = RegExpState::new();
        state.set_last_index(start);
        state.exec(
            &self.inner,
            input,
            self.flags.sticky,
            self.flags.global,
            self.flags.unicode || self.flags.unicode_sets,
        )
    }

    /// Parse pattern + raw flag string, compile via regress, validate flags.
    /// Returns `Err(JsError)` with kind `SyntaxError` on any failure.
    pub fn new(pattern: JsString, raw_flags: &str) -> Result<Self, JsError> {
        let flags = parse_flags(raw_flags).map_err(|e| JsError::syntax(e.message()))?;
        let regress_flags = flags.to_regress_flags();
        let unicode_mode = flags.unicode || flags.unicode_sets;

        // ES RegExp pattern is a UTF-16 sequence. In unicode modes (u/v) the
        // source is decoded to code points (surrogate pairs combine) and the
        // matcher decodes input the same way (Utf16Input). In non-unicode
        // mode the source stays as code units, matching Ucs2Input's per-unit
        // decoding. Lone surrogates are preserved as their code-unit value in
        // both modes, exactly as regress's input indexers produce them.
        let code_points: Vec<u32> = if unicode_mode {
            let mut out = Vec::with_capacity(pattern.as_utf16().len());
            let mut i = 0;
            let units = pattern.as_utf16();
            while i < units.len() {
                let u1 = units[i];
                if (0xD800..=0xDBFF).contains(&u1)
                    && i + 1 < units.len()
                    && (0xDC00..=0xDFFF).contains(&units[i + 1])
                {
                    let u2 = units[i + 1];
                    let cp = 0x1_0000 + (((u1 as u32) & 0x3FF) << 10) | ((u2 as u32) & 0x3FF);
                    out.push(cp);
                    i += 2;
                } else {
                    out.push(u1 as u32);
                    i += 1;
                }
            }
            out
        } else {
            pattern.as_utf16().iter().map(|&u| u as u32).collect()
        };

        let inner = Regex::from_unicode(code_points.into_iter(), regress_flags)
            .map_err(|e| JsError::syntax(format!("Invalid regular expression: {e}")))?;
        Ok(Self {
            pattern,
            flags,
            inner,
        })
    }

    pub fn pattern(&self) -> &JsString {
        &self.pattern
    }

    pub fn flags(&self) -> &RegExpFlags {
        &self.flags
    }

    /// Create a fresh mutable state carrier for exec/test iteration.
    /// `lastIndex` starts at 0 per ES spec; host may overwrite for resume.
    pub fn initial_state(&self) -> RegExpState {
        RegExpState::new()
    }

    /// ES `RegExp.prototype.exec`: returns match info or None, mutates state
    /// per global/sticky semantics. Input is the raw UTF-16 code-unit slice of
    /// the target string so indices line up with JS string indexing.
    pub fn exec(&self, input: &[u16], state: &mut RegExpState) -> Option<MatchInfo> {
        state.exec(
            &self.inner,
            input,
            self.flags.sticky,
            self.flags.global,
            self.flags.unicode || self.flags.unicode_sets,
        )
    }

    /// ES `RegExp.prototype.test`: boolean projection of exec, same state
    /// mutation rules.
    pub fn test(&self, input: &[u16], state: &mut RegExpState) -> bool {
        self.exec(input, state).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_flags_compile() {
        let re = RegExp::new(JsString::from_str("a"), "gi").unwrap();
        assert!(re.flags().global);
        assert!(re.flags().ignore_case);
        assert!(!re.flags().sticky);
    }

    #[test]
    fn duplicate_flag_is_syntax_error() {
        let err = RegExp::new(JsString::from_str("a"), "gg").unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::SyntaxError);
    }

    #[test]
    fn unknown_flag_is_syntax_error() {
        let err = RegExp::new(JsString::from_str("a"), "x").unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::SyntaxError);
    }

    #[test]
    fn invalid_pattern_is_syntax_error() {
        let err = RegExp::new(JsString::from_str("("), "").unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::SyntaxError);
    }

    // REGEXP-SEMANTIC: basic exec advances lastIndex under g flag.
    // Mirrors test262 built-ins/RegExp/prototype/exec/S15.10.6.2_A1_T1.
    #[test]
    fn exec_global_advances_last_index() {
        let re = RegExp::new(JsString::from_str("a"), "g").unwrap();
        let input = JsString::from_str("aba");
        let mut state = re.initial_state();

        let m1 = re.exec(input.as_utf16(), &mut state).expect("first match");
        assert_eq!(m1.range.start, 0);
        assert_eq!(state.last_index(), 1);

        let m2 = re.exec(input.as_utf16(), &mut state).expect("second match");
        assert_eq!(m2.range.start, 2);
        assert_eq!(state.last_index(), 3);

        assert!(re.exec(input.as_utf16(), &mut state).is_none());
        assert_eq!(state.last_index(), 0);
    }

    // REGEXP-SEMANTIC: sticky anchors at lastIndex and does not search ahead.
    // Mirrors test262 built-ins/RegExp/prototype/exec/y-sticky.js semantics.
    #[test]
    fn exec_sticky_anchors_at_last_index() {
        let re = RegExp::new(JsString::from_str("a"), "y").unwrap();
        let input = JsString::from_str("ba");
        let mut state = re.initial_state();

        // lastIndex=0, char='b' ≠ 'a' → no match, reset to 0.
        assert!(re.exec(input.as_utf16(), &mut state).is_none());
        assert_eq!(state.last_index(), 0);

        // Manually advance to position where 'a' lives.
        state.set_last_index(1);
        let m = re.exec(input.as_utf16(), &mut state).expect("sticky hit");
        assert_eq!(m.range.start, 1);
        assert_eq!(state.last_index(), 2);
    }

    // REGEXP-SEMANTIC: capture groups and named groups surface correctly.
    // Mirrors test262 built-ins/RegExp/named-groups static expectations.
    #[test]
    fn exec_capture_groups_and_named_groups() {
        let re = RegExp::new(JsString::from_str("(?<year>\\d{4})-(\\d{2})"), "").unwrap();
        let input = JsString::from_str("2026-12");
        let mut state = re.initial_state();
        let m = re.exec(input.as_utf16(), &mut state).expect("match");

        assert_eq!(m.captures.len(), 2);
        // regress `captures` lists capture groups only (group 0 is `range`),
        // so captures[0] = first group = year, captures[1] = second group.
        assert_eq!(m.captures[0].as_ref().map(|r| r.start..r.end), Some(0..4));
        assert_eq!(m.captures[1].as_ref().map(|r| r.start..r.end), Some(5..7));
        assert_eq!(m.range.start, 0);
        assert_eq!(m.range.end, 7);
        assert_eq!(
            m.named_group_range("year").map(|r| r.start..r.end),
            Some(0..4)
        );
    }

    // REGEXP-SEMANTIC: test returns bool and mutates state identically to exec.
    #[test]
    fn test_mutates_state_like_exec() {
        let re = RegExp::new(JsString::from_str("a"), "g").unwrap();
        let input = JsString::from_str("aa");
        let mut state = re.initial_state();
        assert!(re.test(input.as_utf16(), &mut state));
        assert_eq!(state.last_index(), 1);
        assert!(re.test(input.as_utf16(), &mut state));
        assert_eq!(state.last_index(), 2);
        assert!(!re.test(input.as_utf16(), &mut state));
        assert_eq!(state.last_index(), 0);
    }

    // REGEXP-SEMANTIC: non-global / non-sticky exec neither reads nor writes
    // lastIndex. Mirrors test262 built-ins/RegExp/prototype/exec/S15.10.6.2_A1_T1
    // (lastIndex is only observed for global/sticky instances).
    #[test]
    fn exec_non_global_leaves_last_index_alone() {
        let re = RegExp::new(JsString::from_str("a"), "").unwrap();
        let input = JsString::from_str("ba");
        let mut state = re.initial_state();
        state.set_last_index(5);

        let m = re.exec(input.as_utf16(), &mut state).expect("match");
        assert_eq!(m.range.start, 1);
        assert_eq!(state.last_index(), 5);
    }

    // REGEXP-SEMANTIC: with the `u` flag, a lastIndex landing inside a
    // surrogate pair snaps back to the pair start (ES RegExpExecInternal maps
    // lastIndex to the containing code point). Mirrors test262 unicode-mode
    // lastIndex behaviour for astral input.
    #[test]
    fn exec_unicode_snaps_mid_pair_last_index() {
        let re = RegExp::new(JsString::from_str("."), "gu").unwrap();
        // U+1F600 = D83D DE00, followed by 'a'.
        let input = JsString::from_str("\u{1F600}a");
        let mut state = re.initial_state();
        state.set_last_index(1); // middle of the surrogate pair

        let m = re.exec(input.as_utf16(), &mut state).expect("snap match");
        assert_eq!(m.range.start, 0);
        assert_eq!(m.range.end, 2);
        assert_eq!(state.last_index(), 2);
    }

    // REGEXP-SEMANTIC: without `u`, matching proceeds on UTF-16 code units
    // (UCS-2), so lastIndex=1 legally lands on the low surrogate and a `.`
    // matches that single code unit. Mirrors test262 non-unicode semantics.
    #[test]
    fn exec_non_unicode_matches_individual_code_units() {
        let re = RegExp::new(JsString::from_str("."), "g").unwrap();
        let input = JsString::from_str("\u{1F600}a");
        let mut state = re.initial_state();
        state.set_last_index(1);

        let m = re
            .exec(input.as_utf16(), &mut state)
            .expect("code unit match");
        assert_eq!(m.range.start, 1);
        assert_eq!(m.range.end, 2);
        assert_eq!(state.last_index(), 2);
    }

    // REGEXP-SEMANTIC: lookbehind + backreference + named group are carried by
    // regress; this asserts the host projection keeps their ranges intact.
    // Mirrors test262 built-ins/RegExp/lookBehind and backreference samples.
    #[test]
    fn exec_lookbehind_and_backreference() {
        let re = RegExp::new(JsString::from_str("(?<=\\$)\\d+"), "").unwrap();
        let input = JsString::from_str("$42");
        let mut state = re.initial_state();
        let m = re
            .exec(input.as_utf16(), &mut state)
            .expect("lookbehind match");
        assert_eq!(m.range.start, 1);
        assert_eq!(m.range.end, 3);

        let re = RegExp::new(JsString::from_str("(\\w)\\1"), "").unwrap();
        let input = JsString::from_str("abba");
        let mut state = re.initial_state();
        let m = re
            .exec(input.as_utf16(), &mut state)
            .expect("backref match");
        assert_eq!(m.range.start..m.range.end, 1..3);
    }

    // REGEXP-SEMANTIC: v-mode class-set intersection. Mirrors test262
    // built-ins/RegExp/prototype/unicodeSets intersection semantics
    // (`[\w&&\d]` matches digits only).
    #[test]
    fn exec_unicode_sets_intersection() {
        let re = RegExp::new(JsString::from_str("[\\w&&\\d]"), "v").unwrap();
        let mut state = re.initial_state();
        assert!(re.test(JsString::from_str("5").as_utf16(), &mut state));
        assert!(!re.test(JsString::from_str("a").as_utf16(), &mut state));
    }

    // REGEXP-SEMANTIC: u and v together are a SyntaxError (flag grammar).
    #[test]
    fn u_v_combination_is_syntax_error() {
        let err = RegExp::new(JsString::from_str("a"), "uv").unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::SyntaxError);
    }
}
