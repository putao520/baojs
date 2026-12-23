//! Segmenter for the Intl service module, backed by ICU4X 2.4.x.
//!
//! Coverage against ECMA-402 (docs/icu4x-evaluation.md §4.5):
//! - **A (direct)**: grapheme, word, sentence segmentation; UTF-16 input.
//!   `Intl.Segmenter.prototype.segment` is served by [`segment_utf16`], which
//!   returns each segment's `[start, end)` code-unit range and, for word
//!   granularity, its `isWordLike` flag.
//!
//! @trace REQ-BAOJS-007
use icu::segmenter::GraphemeClusterSegmenterBorrowed;
use icu::segmenter::SentenceSegmenterBorrowed;
use icu::segmenter::WordSegmenterBorrowed;
use icu::segmenter::options::SentenceBreakInvariantOptions;
use icu::segmenter::options::WordBreakInvariantOptions;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmenterGranularity {
    Grapheme,
    Word,
    Sentence,
}

impl SegmenterGranularity {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "grapheme" => Self::Grapheme,
            "word" => Self::Word,
            "sentence" => Self::Sentence,
            _ => return None,
        })
    }
}

/// One `Intl.Segmenter` segment: UTF-16 `[start, end)` plus, for word
/// granularity, the ECMA-402 `isWordLike` flag (omitted for other
/// granularities).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub start: usize,
    pub end: usize,
    pub is_word_like: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
pub struct GraphemeSegmenter {
    inner: GraphemeClusterSegmenterBorrowed<'static>,
}

impl GraphemeSegmenter {
    pub fn new() -> Self {
        Self {
            inner: icu::segmenter::GraphemeClusterSegmenter::new(),
        }
    }

    pub fn segment_utf16(&self, input: &[u16]) -> Vec<usize> {
        self.inner.segment_utf16(input).collect()
    }
}

impl Default for GraphemeSegmenter {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordSegment {
    pub start: usize,
    pub end: usize,
    pub is_word_like: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct WordSegmenter {
    inner: WordSegmenterBorrowed<'static>,
}

impl WordSegmenter {
    pub fn new() -> Self {
        Self {
            inner: icu::segmenter::WordSegmenter::new_auto(WordBreakInvariantOptions::default()),
        }
    }

    pub fn segment_utf16(&self, input: &[u16]) -> Vec<WordSegment> {
        let mut out = Vec::new();
        let mut prev = 0usize;
        for (boundary, word_type) in self.inner.segment_utf16(input).iter_with_word_type() {
            if boundary > prev {
                out.push(WordSegment {
                    start: prev,
                    end: boundary,
                    is_word_like: word_type.is_word_like(),
                });
                prev = boundary;
            }
        }
        out
    }
}

impl Default for WordSegmenter {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentenceSegment {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct SentenceSegmenter {
    inner: SentenceSegmenterBorrowed<'static>,
}

impl SentenceSegmenter {
    pub fn new() -> Self {
        Self {
            inner: icu::segmenter::SentenceSegmenter::new(SentenceBreakInvariantOptions::default()),
        }
    }

    pub fn segment_utf16(&self, input: &[u16]) -> Vec<SentenceSegment> {
        let mut out = Vec::new();
        let mut prev = 0usize;
        for b in self.inner.segment_utf16(input) {
            if b > prev {
                out.push(SentenceSegment {
                    start: prev,
                    end: b,
                });
                prev = b;
            }
        }
        out
    }
}

impl Default for SentenceSegmenter {
    fn default() -> Self {
        Self::new()
    }
}

/// Segments `input` (UTF-16) at the requested granularity, returning every
/// `[start, end)` segment. Grapheme/sentence segments carry no `isWordLike`
/// flag; word segments carry it.
pub fn segment_utf16(input: &[u16], granularity: SegmenterGranularity) -> Vec<Segment> {
    match granularity {
        SegmenterGranularity::Grapheme => {
            let boundaries = GraphemeSegmenter::new().segment_utf16(input);
            ranges_from_boundaries(&boundaries)
                .into_iter()
                .map(|(start, end)| Segment {
                    start,
                    end,
                    is_word_like: None,
                })
                .collect()
        }
        SegmenterGranularity::Word => WordSegmenter::new()
            .segment_utf16(input)
            .into_iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                is_word_like: Some(segment.is_word_like),
            })
            .collect(),
        SegmenterGranularity::Sentence => SentenceSegmenter::new()
            .segment_utf16(input)
            .into_iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                is_word_like: None,
            })
            .collect(),
    }
}

/// ECMA-402 `%Segments.prototype%.containing(index)` service-side
/// FindBoundary computation: the segment whose UTF-16 `[start, end)` range
/// contains the integer index, or `None` for the JS `undefined` result when
/// the integer index is negative or `>= input.len()`.
///
/// `index` is the raw `ToNumber(index)` result. The ECMA-402
/// ToIntegerOrInfinity steps (NaN and ±0 become +0; truncation toward zero)
/// are applied here so the JS binding only has to perform the `ToNumber`
/// conversion.
pub fn containing_utf16(
    input: &[u16],
    granularity: SegmenterGranularity,
    index: f64,
) -> Option<Segment> {
    let integer = if index.is_nan() { 0.0 } else { index.trunc() };
    if !integer.is_finite() || integer < 0.0 || integer >= input.len() as f64 {
        return None;
    }
    let index = integer as usize;
    segment_utf16(input, granularity)
        .into_iter()
        .find(|segment| segment.start <= index && index < segment.end)
}

/// Turns ICU4X's boundary list (`[0, b1, b2, ..., n]`) into `[start, end)`
/// ranges. A boundary list that does not begin at 0 or does not end at the
/// input length still yields the trailing range (the ICU4X iterator always
/// includes both endpoints by contract).
fn ranges_from_boundaries(boundaries: &[usize]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut iter = boundaries.iter().copied();
    let Some(mut prev) = iter.next() else {
        return out;
    };
    for boundary in iter {
        if boundary > prev {
            out.push((prev, boundary));
            prev = boundary;
        }
    }
    out
}
