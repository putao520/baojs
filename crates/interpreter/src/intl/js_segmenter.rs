//! `Intl.Segmenter` JS binding.
//!
//! `segment(input)` returns a `Segments` object carrying the granularity and
//! input internal slots. Each `[Symbol.iterator]()` call creates an independent
//! `SegmentIterator` with its own cursor; each yielded value and each
//! `containing(index)` result is a `{ segment, index, input, isWordLike? }`
//! data object matching ECMA-402.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-034 @trace REQ-BAOJS-039
use crate::error::JsError;
use crate::intl::js_support::{
    create_intl_instance, get_options_object, instance_slot, option_string, read_locale_matcher,
    realm_prototype, register, to_js_error, with_registered,
};
use crate::intl::segmenter::{Segment, SegmenterGranularity, containing_utf16, segment_utf16};
use crate::object::{ObjectRef, PropertyKey};
use crate::string::JsString;
use crate::value::Value;
use crate::vm::Vm;

thread_local! {
    static SEGMENTER_REGISTRY: std::cell::RefCell<Vec<Option<SegmenterState>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Clone)]
pub(crate) struct SegmenterState {
    pub granularity: SegmenterGranularity,
    pub locale: String,
}

pub(crate) fn segmenter_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: a modern Intl constructor called without `new`
    // (NewTarget undefined) is the specified TypeError.
    let Some(new_target) = vm.constructing_new_target() else {
        return Err(JsError::type_error(
            "Constructor Intl.Segmenter requires 'new'",
        ));
    };
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(NewTarget,
    // "%Intl.Segmenter.prototype%").
    let object = create_intl_instance(vm, this, "Segmenter")?;
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    // ECMA-402 Intl.Segmenter step 3: GetOptionsObject(options) throws a
    // TypeError for null and every primitive before any option is read.
    let options = get_options_object(vm, arguments.get(1))?;
    let options_bag = Some(&options);
    let matcher = read_locale_matcher(vm, options_bag)?;
    let granularity = match option_string(vm, options_bag, "granularity")? {
        None => SegmenterGranularity::Grapheme,
        Some(text) => SegmenterGranularity::parse(&text).ok_or_else(|| {
            to_js_error(crate::intl::error::IntlError::InvalidValue(format!(
                "granularity `{text}`"
            )))
        })?,
    };
    // Segmenter has no relevant extension keys: ResolveLocale drops every
    // Unicode extension and falls back to the default locale when none of the
    // requested locales is available.
    let resolved = super::locale::resolve_locale(&requested, matcher, &[], &[], |_, _| {
        Ok::<Vec<Option<String>>, crate::intl::error::IntlError>(Vec::new())
    })
    .map_err(to_js_error)?;
    let locale = resolved.locale;
    // Validate the locale so a bad tag is a RangeError at construction.
    crate::intl::locale::parse_locale(&locale).map_err(to_js_error)?;
    let state = SegmenterState {
        granularity,
        locale,
    };
    let id = SEGMENTER_REGISTRY.with(|registry| register(registry, state));
    super::js_support::set_instance_slot(&object, id, "Intl.Segmenter");
    Ok(Value::Object(object))
}

/// Hidden own-property keys carrying the `Segments` internal slots
/// ([[SegmentsSegmenter]], [[SegmentsString]]; ECMA-402 §21.1.2) and the
/// `SegmentIterator` internal slots ([[IteratingSegmenter]],
/// [[IteratedString]], [[IteratedStringNextSegmentCodeUnitIndex]]; §21.1.3).
/// The key sets are distinct so a SegmentIterator never satisfies the
/// `containing` brand check and vice versa. Leading U+0000 keeps them
/// unreachable from source and filtered out of own-key enumeration.
const SEGMENTS_GRANULARITY_KEY: &str = "\u{0}baojs-segments-granularity";
const SEGMENTS_INPUT_KEY: &str = "\u{0}baojs-segments-input";
const SEGMENT_ITERATOR_GRANULARITY_KEY: &str = "\u{0}baojs-segment-iterator-granularity";
const SEGMENT_ITERATOR_INPUT_KEY: &str = "\u{0}baojs-segment-iterator-input";
const SEGMENT_ITERATOR_NEXT_INDEX_KEY: &str = "\u{0}baojs-segment-iterator-next-index";

/// Registry names for the realm-internal Segmenter prototypes (installed by
/// `js_install` via `vm::register_intl_prototype`).
const SEGMENTS_PROTOTYPE_REGISTRY_NAME: &str = "SegmentsPrototype";
const SEGMENT_ITERATOR_PROTOTYPE_REGISTRY_NAME: &str = "SegmentIteratorPrototype";

/// Realm-global sentinel keys that keep the realm-internal `%Segments.prototype%`
/// and `%SegmentIterator.prototype%` alive. The realm intrinsic registry holds
/// them only through `Weak` handles (the realm record must not retain realm
/// objects), and neither prototype is a property of any reachable object, so
/// without a strong owner they would be reclaimed as soon as
/// `install_segments_prototype_support` returns. Like the other realm-internal
/// prototypes (`%IteratorPrototype%`, `%Promise.prototype%`), they live in the
/// realm global's own property table under U+0000 keys, filtered out of
/// own-key enumeration and invisible to JS reflection.
pub(crate) const SEGMENTS_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-segments-prototype";
pub(crate) const SEGMENT_ITERATOR_PROTOTYPE_INTERNAL: &str =
    "\u{0}baojs-segment-iterator-prototype";

pub(crate) fn segmenter_segment(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.Segmenter")?;
    let input_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let input = vm.to_string(&input_value)?;
    let granularity = SEGMENTER_REGISTRY.with(|registry| {
        with_registered(registry, id, "Intl.Segmenter", |state| state.granularity)
    })?;
    let segments_prototype = realm_prototype(vm, SEGMENTS_PROTOTYPE_REGISTRY_NAME)?;
    let segments = crate::object::JsObject::new_with_prototype(Some(segments_prototype));
    crate::gc::register_object(&segments);
    // ECMA-402 §21.1.2 CreateSegmentsObject internal slots: the segments
    // object carries the segmenter granularity and the input string; each
    // `[Symbol.iterator]()` call creates a fresh SegmentIterator over these
    // same slots with its own cursor, and `containing(index)` reads them
    // without touching any iteration state.
    define_segment_slot(
        &segments,
        SEGMENTS_GRANULARITY_KEY,
        granularity_to_value(granularity),
    );
    define_segment_slot(&segments, SEGMENTS_INPUT_KEY, Value::String(input));
    Ok(Value::Object(segments))
}

fn granularity_to_value(granularity: SegmenterGranularity) -> Value {
    Value::String(JsString::from_str(match granularity {
        SegmenterGranularity::Grapheme => "grapheme",
        SegmenterGranularity::Word => "word",
        SegmenterGranularity::Sentence => "sentence",
    }))
}

fn granularity_from_value(value: &Value) -> Option<SegmenterGranularity> {
    let Value::String(text) = value else {
        return None;
    };
    SegmenterGranularity::parse(&text.to_lossy_string())
}

fn define_segment_slot(object: &ObjectRef, key: &str, value: Value) {
    crate::object::define_with_attributes(
        object,
        key,
        value,
        crate::object::PropertyAttributes::builtin(),
    );
}

/// `%Segments.prototype%[@@iterator]()` (ECMA-402 §21.1.2): CreateSegmentIterator
/// — returns a fresh SegmentIterator object whose [[IteratedString]]/granularity
/// copy the Segments slots and whose [[SegmentsIndex]] starts at 0, so nested
/// iteration and `containing()` never interfere with each other.
pub(crate) fn segments_iterator(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(segments)) = this else {
        return Err(JsError::type_error(
            "Segments iterator called on an incompatible receiver",
        ));
    };
    let borrowed = segments.borrow();
    let granularity = borrowed
        .get(&PropertyKey::from_str(SEGMENTS_GRANULARITY_KEY))
        .as_ref()
        .and_then(granularity_from_value)
        .ok_or_else(|| {
            JsError::type_error("Segments iterator called on an incompatible receiver")
        })?;
    let input = borrowed
        .get(&PropertyKey::from_str(SEGMENTS_INPUT_KEY))
        .ok_or_else(|| {
            JsError::type_error("Segments iterator called on an incompatible receiver")
        })?;
    drop(borrowed);
    let iterator_prototype = realm_prototype(vm, SEGMENT_ITERATOR_PROTOTYPE_REGISTRY_NAME)?;
    let iterator = crate::object::JsObject::new_with_prototype(Some(iterator_prototype));
    crate::gc::register_object(&iterator);
    define_segment_slot(
        &iterator,
        SEGMENT_ITERATOR_GRANULARITY_KEY,
        granularity_to_value(granularity),
    );
    define_segment_slot(&iterator, SEGMENT_ITERATOR_INPUT_KEY, input);
    define_segment_slot(
        &iterator,
        SEGMENT_ITERATOR_NEXT_INDEX_KEY,
        Value::Number(0.0),
    );
    Ok(Value::Object(iterator))
}

/// `%SegmentIterator.prototype%.next()` (ECMA-402 §21.1.3): reads the
/// iterator's own cursor slot, finds the segment containing it, advances the
/// cursor to the segment end, and returns `{ value, done }`.
pub(crate) fn segments_next(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(iterator)) = this else {
        return Err(JsError::type_error(
            "SegmentIterator next called on an incompatible receiver",
        ));
    };
    let (granularity, input, cursor) = {
        let borrowed = iterator.borrow();
        let granularity = borrowed
            .get(&PropertyKey::from_str(SEGMENT_ITERATOR_GRANULARITY_KEY))
            .as_ref()
            .and_then(granularity_from_value)
            .ok_or_else(|| {
                JsError::type_error("SegmentIterator next called on an incompatible receiver")
            })?;
        let Value::String(input) = borrowed
            .get(&PropertyKey::from_str(SEGMENT_ITERATOR_INPUT_KEY))
            .ok_or_else(|| {
                JsError::type_error("SegmentIterator next called on an incompatible receiver")
            })?
        else {
            return Err(JsError::internal("SegmentIterator lost its input string"));
        };
        let cursor = borrowed
            .get(&PropertyKey::from_str(SEGMENT_ITERATOR_NEXT_INDEX_KEY))
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0) as usize;
        (granularity, input, cursor)
    };
    let units = input.as_utf16();
    let segments = segment_utf16(units, granularity);
    let Some(segment) = segments
        .iter()
        .find(|segment| segment.start >= cursor)
        .copied()
    else {
        return make_iter_result(vm, Value::Undefined, true);
    };
    iterator.borrow_mut().set(
        PropertyKey::from_str(SEGMENT_ITERATOR_NEXT_INDEX_KEY),
        Value::Number(segment.end as f64),
    )?;
    let object = build_segment_object(vm, &segment, &input, units)?;
    make_iter_result(vm, object, false)
}

/// `%Segments.prototype%.containing(index)` (ECMA-402 §21.1.4): ToNumber(index),
/// FindBoundary through the service layer, and CreateSegmentDataObject; an
/// out-of-range/invalid index is `undefined`. Receivers lacking
/// [[SegmentsSegmenter]] raise TypeError.
pub(crate) fn segments_containing(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let Some(Value::Object(segments)) = this else {
        return Err(JsError::type_error(
            "Segments.prototype.containing called on an incompatible receiver",
        ));
    };
    let (granularity, input) = {
        let borrowed = segments.borrow();
        let granularity = borrowed
            .get(&PropertyKey::from_str(SEGMENTS_GRANULARITY_KEY))
            .as_ref()
            .and_then(granularity_from_value)
            .ok_or_else(|| {
                JsError::type_error(
                    "Segments.prototype.containing called on an incompatible receiver",
                )
            })?;
        let Value::String(input) = borrowed
            .get(&PropertyKey::from_str(SEGMENTS_INPUT_KEY))
            .ok_or_else(|| {
                JsError::type_error(
                    "Segments.prototype.containing called on an incompatible receiver",
                )
            })?
        else {
            return Err(JsError::internal("Segments object lost its input string"));
        };
        (granularity, input)
    };
    let index = vm.to_number(arguments.first().unwrap_or(&Value::Undefined))?;
    let units = input.as_utf16();
    let Some(segment) = containing_utf16(units, granularity, index) else {
        return Ok(Value::Undefined);
    };
    build_segment_object(vm, &segment, &input, units)
}

/// Builds one `{ segment, index, input, isWordLike? }` segment data object.
fn build_segment_object(
    vm: &mut Vm,
    segment: &Segment,
    input: &JsString,
    units: &[u16],
) -> Result<Value, JsError> {
    let text = JsString::from_utf16(&units[segment.start..segment.end]);
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(PropertyKey::from_str("segment"), Value::String(text))?;
        borrowed.set(
            PropertyKey::from_str("index"),
            Value::Number(segment.start as f64),
        )?;
        borrowed.set(PropertyKey::from_str("input"), Value::String(input.clone()))?;
        if let Some(is_word_like) = segment.is_word_like {
            borrowed.set(
                PropertyKey::from_str("isWordLike"),
                Value::Boolean(is_word_like),
            )?;
        }
    }
    Ok(Value::Object(object))
}

pub(crate) fn segmenter_resolved_options(
    vm: &mut Vm,
    this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    let id = instance_slot(this, "Intl.Segmenter")?;
    let state = SEGMENTER_REGISTRY
        .with(|registry| with_registered(registry, id, "Intl.Segmenter", |state| state.clone()))?;
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(
            PropertyKey::from_str("locale"),
            Value::String(JsString::from_str(&state.locale)),
        )?;
        borrowed.set(
            PropertyKey::from_str("granularity"),
            Value::String(JsString::from_str(match state.granularity {
                SegmenterGranularity::Grapheme => "grapheme",
                SegmenterGranularity::Word => "word",
                SegmenterGranularity::Sentence => "sentence",
            })),
        )?;
    }
    Ok(Value::Object(object))
}

fn make_iter_result(vm: &mut Vm, value: Value, done: bool) -> Result<Value, JsError> {
    let prototype = vm.realm_object_prototype();
    let object = crate::object::JsObject::new_with_prototype(Some(prototype));
    crate::gc::register_object(&object);
    {
        let mut borrowed = object.borrow_mut();
        borrowed.set(PropertyKey::from_str("value"), value)?;
        borrowed.set(PropertyKey::from_str("done"), Value::Boolean(done))?;
    }
    Ok(Value::Object(object))
}
