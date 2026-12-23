//! ListFormat for the Intl service module, backed by ICU4X 2.4.x.
//!
//! Coverage against ECMA-402 (docs/icu4x-evaluation.md §4.7):
//! - **A (direct)**: conjunction (and), disjunction (or), unit lists; style
//!   long/short/narrow (`ListLength::Wide/Short/Narrow`), `format` and
//!   `formatToParts` (via `writeable::Part` annotations), `resolvedOptions`.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034
use crate::intl::error::IntlError;
use icu::list::options::{ListFormatterOptions, ListLength};
use icu::list::{ListFormatter, ListFormatterPreferences, parts};
use icu::locale::Locale;
use writeable::{Part, PartsWrite, Writeable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListType {
    Conjunction,
    Disjunction,
    Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStyle {
    Long,
    Short,
    Narrow,
}

impl From<ListStyle> for ListLength {
    fn from(style: ListStyle) -> Self {
        match style {
            ListStyle::Long => ListLength::Wide,
            ListStyle::Short => ListLength::Short,
            ListStyle::Narrow => ListLength::Narrow,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListFormatOptions {
    pub style: Option<ListStyle>,
}

/// One `formatToParts` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPart {
    pub part_type: &'static str,
    pub value: String,
}

#[derive(Debug)]
pub struct IntlListFormat {
    formatter: ListFormatter,
    locale: String,
    list_type: ListType,
    style: ListStyle,
}

impl IntlListFormat {
    pub fn new(
        locale_tag: &str,
        list_type: ListType,
        options: ListFormatOptions,
    ) -> Result<Self, IntlError> {
        let locale =
            Locale::try_from_str(locale_tag).map_err(|e| IntlError::LocaleParse(e.to_string()))?;
        let resolved_locale = locale.to_string();
        let style = options.style.unwrap_or(ListStyle::Long);
        let prefs: ListFormatterPreferences = (&locale).into();
        let mut icu_options = ListFormatterOptions::default();
        icu_options.length = Some(ListLength::from(style));
        let formatter = match list_type {
            ListType::Conjunction => ListFormatter::try_new_and(prefs, icu_options),
            ListType::Disjunction => ListFormatter::try_new_or(prefs, icu_options),
            ListType::Unit => ListFormatter::try_new_unit(prefs, icu_options),
        }
        .map_err(|e| IntlError::DataUnavailable(e.to_string()))?;
        Ok(Self {
            formatter,
            locale: resolved_locale,
            list_type,
            style,
        })
    }

    pub fn locale(&self) -> &str {
        &self.locale
    }

    pub fn list_type(&self) -> ListType {
        self.list_type
    }

    pub fn style(&self) -> ListStyle {
        self.style
    }

    pub fn format(&self, values: &[&str]) -> String {
        self.formatter.format_to_string(values.iter().copied())
    }

    /// `formatToParts`: splits the formatted list into element and literal
    /// runs using ICU4X's `list::parts` annotations.
    pub fn format_to_parts(&self, values: &[&str]) -> Vec<ListPart> {
        let mut collector = ListPartCollector::default();
        if self
            .formatter
            .format(values.iter().copied())
            .write_to_parts(&mut collector)
            .is_err()
        {
            // A write into an in-memory String never fails; a failure would be
            // a logic error, surfaced as an empty parts list rather than a
            // fabricated split.
            return Vec::new();
        }
        collector.finish()
    }
}

#[derive(Default)]
struct ListPartCollector {
    entries: Vec<ListPart>,
    current: String,
    current_part: Option<&'static str>,
}

impl ListPartCollector {
    fn flush(&mut self) {
        if !self.current.is_empty() {
            self.entries.push(ListPart {
                part_type: self.current_part.unwrap_or("literal"),
                value: std::mem::take(&mut self.current),
            });
        }
    }

    fn finish(mut self) -> Vec<ListPart> {
        self.flush();
        self.entries
    }
}

impl PartsWrite for ListPartCollector {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut f: impl FnMut(&mut Self::SubPartsWrite) -> std::fmt::Result,
    ) -> std::fmt::Result {
        let previous = self.current_part;
        self.flush();
        self.current_part = Some(if part == parts::ELEMENT {
            "element"
        } else {
            "literal"
        });
        let result = f(self);
        self.flush();
        self.current_part = previous;
        result
    }
}

impl std::fmt::Write for ListPartCollector {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.current.push_str(s);
        Ok(())
    }
}
