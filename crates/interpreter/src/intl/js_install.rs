//! Installs the `Intl` namespace object and its constructors on the realm
//! global. Called once from `builtins::install` while both `%Object.prototype%`
//! and `%Function.prototype%` are still owned.
//!
//! @trace REQ-BAOJS-007 @trace REQ-BAOJS-029
use crate::builtins::{
    builtin_constructor_function, builtin_native_with_length, define_builtin,
    define_function_builtin, define_function_fixed,
};
use crate::error::JsError;
use crate::intl::js_support::{
    coerce_options, define_getter_property, define_to_string_tag, make_array, read_locale_matcher,
    to_js_error,
};
use crate::object::{JsObject, ObjectRef, PropertyKey};
use crate::string::JsString;
use crate::value::{FunctionRef, JsFunction, NativeFunction, Value};
use crate::vm::Vm;

/// Installs `Intl` and every member constructor/method on `global`.
pub(crate) fn install_intl(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    // @trace REQ-BAOJS-037 the realm identity is recorded before any builtin
    // creation so every native captures its fixed realm slot. Registering
    // the Intl fallback symbol updates the existing record in place.
    super::js_support::install_fallback_symbol(global, object_prototype, function_prototype);
    let intl = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&intl);

    install_locale(&intl, object_prototype, function_prototype);
    install_collator(&intl, object_prototype, function_prototype);
    install_date_time_format(&intl, object_prototype, function_prototype);
    install_number_format(&intl, object_prototype, function_prototype);
    install_plural_rules(&intl, object_prototype, function_prototype);
    install_list_format(&intl, object_prototype, function_prototype);
    install_segmenter(&intl, object_prototype, function_prototype, global);
    install_display_names(&intl, object_prototype, function_prototype);
    install_relative_time_format(&intl, object_prototype, function_prototype);

    define_builtin(
        &intl,
        "getCanonicalLocales",
        builtin_native_with_length(
            function_prototype,
            "getCanonicalLocales",
            1,
            get_canonical_locales,
        ),
    );
    define_builtin(
        &intl,
        "supportedValuesOf",
        builtin_native_with_length(
            function_prototype,
            "supportedValuesOf",
            1,
            supported_values_of,
        ),
    );
    define_to_string_tag(&intl, "Intl");

    define_builtin(global, "Intl", Value::Object(intl));
}

fn new_prototype(object_prototype: &ObjectRef) -> ObjectRef {
    let prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&prototype);
    prototype
}

fn install_proto_method(
    prototype: &ObjectRef,
    function_prototype: &ObjectRef,
    name: &str,
    length: u32,
    function: NativeFunction,
) {
    define_builtin(
        prototype,
        name,
        builtin_native_with_length(function_prototype, name, length, function),
    );
}

fn install_constructor(
    intl: &ObjectRef,
    prototype: &ObjectRef,
    function_prototype: &ObjectRef,
    name: &str,
    length: u32,
    construct: NativeFunction,
) -> FunctionRef {
    let constructor = builtin_constructor_function(name, length, construct);
    constructor.set_proto(Some(function_prototype.clone()));
    define_function_fixed(
        constructor.as_ref(),
        "prototype",
        Value::Object(prototype.clone()),
    );
    define_builtin(
        prototype,
        "constructor",
        Value::Function(constructor.clone()),
    );
    define_builtin(intl, name, Value::Function(constructor.clone()));
    // @trace REQ-BAOJS-037 record the intrinsic `%Intl.<name>%` and its
    // prototype in the realm registry keyed by the intrinsic
    // `Function.prototype`, so Chain/Unwrap use the intrinsic constructor (not
    // the mutable global property) and cross-realm fallback resolves this
    // realm's prototype.
    crate::vm::register_intl_intrinsic(function_prototype, name, &constructor, prototype);
    constructor
}

fn install_locale(intl: &ObjectRef, object_prototype: &ObjectRef, function_prototype: &ObjectRef) {
    let prototype = new_prototype(object_prototype);
    let _constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "Locale",
        1,
        locale_constructor,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "toString",
        0,
        super::js_locale::locale_to_string,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "maximize",
        0,
        super::js_locale::locale_maximize,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "minimize",
        0,
        super::js_locale::locale_minimize,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getCalendars",
        0,
        super::js_locale::locale_get_calendars,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getCollations",
        0,
        super::js_locale::locale_get_collations,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getHourCycles",
        0,
        super::js_locale::locale_get_hour_cycles,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getNumberingSystems",
        0,
        super::js_locale::locale_get_numbering_systems,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getTimeZones",
        0,
        super::js_locale::locale_get_time_zones,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getTextInfo",
        0,
        super::js_locale::locale_get_text_info,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "getWeekInfo",
        0,
        super::js_locale::locale_get_week_info,
    );
    let getters: [(&str, NativeFunction); 12] = [
        ("baseName", super::js_locale::locale_base_name),
        ("calendar", super::js_locale::locale_calendar),
        ("caseFirst", super::js_locale::locale_case_first),
        ("collation", super::js_locale::locale_collation),
        ("firstDayOfWeek", super::js_locale::locale_first_day_of_week),
        ("hourCycle", super::js_locale::locale_hour_cycle),
        ("language", super::js_locale::locale_language),
        ("numeric", super::js_locale::locale_numeric),
        ("numberingSystem", super::js_locale::locale_numbering_system),
        ("region", super::js_locale::locale_region),
        ("script", super::js_locale::locale_script),
        ("variants", super::js_locale::locale_variants),
    ];
    for (property_name, getter) in getters {
        let getter_name = format!("get {property_name}");
        define_getter_property(
            &prototype,
            function_prototype,
            property_name,
            &getter_name,
            getter,
        );
    }
    define_to_string_tag(&prototype, "Intl.Locale");
}

/// Attaches the ECMA-402 static `supportedLocalesOf` to a constructor. Every
/// Intl constructor except `Locale` carries it.
fn with_supported(constructor: &FunctionRef, function_prototype: &ObjectRef) {
    install_supported_locales_of(constructor.as_ref(), function_prototype);
}

fn install_collator(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "Collator",
        0,
        super::js_collator::collator_constructor,
    );
    define_getter_property(
        &prototype,
        function_prototype,
        "compare",
        "get compare",
        super::js_collator::collator_compare_getter,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_collator::collator_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.Collator");
}

fn install_date_time_format(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "DateTimeFormat",
        0,
        super::js_datetime::date_time_format_constructor,
    );
    define_getter_property(
        &prototype,
        function_prototype,
        "format",
        "get format",
        super::js_datetime::date_time_format_format_getter,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatToParts",
        1,
        super::js_datetime::date_time_format_to_parts,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatRange",
        2,
        super::js_datetime::date_time_format_range,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatRangeToParts",
        2,
        super::js_datetime::date_time_format_range_to_parts,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_datetime::date_time_format_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.DateTimeFormat");
}

fn install_number_format(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "NumberFormat",
        0,
        super::js_number::number_format_constructor,
    );
    define_getter_property(
        &prototype,
        function_prototype,
        "format",
        "get format",
        super::js_number::number_format_format_getter,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatToParts",
        1,
        super::js_number::number_format_to_parts,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatRange",
        2,
        super::js_number::number_format_format_range,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatRangeToParts",
        2,
        super::js_number::number_format_format_range_to_parts,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_number::number_format_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.NumberFormat");
}

fn install_plural_rules(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "PluralRules",
        0,
        super::js_plurals::plural_rules_constructor,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "select",
        1,
        super::js_plurals::plural_rules_select,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "selectRange",
        2,
        super::js_plurals::plural_rules_select_range,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_plurals::plural_rules_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.PluralRules");
}

fn install_list_format(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "ListFormat",
        0,
        super::js_list::list_format_constructor,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "format",
        1,
        super::js_list::list_format_format,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatToParts",
        1,
        super::js_list::list_format_to_parts,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_list::list_format_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.ListFormat");
}

fn install_segmenter(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
    global: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "Segmenter",
        0,
        super::js_segmenter::segmenter_constructor,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "segment",
        1,
        super::js_segmenter::segmenter_segment,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_segmenter::segmenter_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.Segmenter");
    install_segments_prototype_support(intl, object_prototype, function_prototype, global);
}

/// `%Segments.prototype%` (ECMA-402 §21.1.2): carries `containing` and
/// `[Symbol.iterator]` (the CreateSegmentIterator factory). `%SegmentIterator
/// .prototype%` (ECMA-402 §21.1.3) carries `next` and links to
/// `%IteratorPrototype%` (resolved from the global sentinel, mirroring the
/// lazy Array/String iterators), inheriting `[Symbol.iterator]`. Both
/// prototypes live only in the realm intrinsic registry
/// (`vm::register_intl_prototype`), never as properties of the `Intl`
/// namespace, so they are invisible to JS reflection. The registry stores
/// `Weak` handles (the realm record must not retain realm objects), so each
/// prototype is also owned by the realm global under a U+0000 sentinel key
/// (filtered out of own-key enumeration); without that owner the prototypes
/// are reclaimed as soon as this function returns and any binding lookup
/// fails with "missing the `SegmentsPrototype` prototype".
fn install_segments_prototype_support(
    _intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
    global: &ObjectRef,
) {
    let iterator_prototype =
        crate::builtins::resolve_intrinsic(global, crate::builtins::ITERATOR_PROTOTYPE_INTERNAL)
            .expect("Intl.Segmenter requires the realm %IteratorPrototype%");
    let segments_prototype = new_prototype(object_prototype);
    install_proto_method(
        &segments_prototype,
        function_prototype,
        "containing",
        1,
        super::js_segmenter::segments_containing,
    );
    crate::object::define_with_attributes_keyed(
        &segments_prototype,
        PropertyKey::Symbol(crate::value::JsSymbol::well_known_iterator()),
        builtin_native_with_length(
            function_prototype,
            "[Symbol.iterator]",
            0,
            super::js_segmenter::segments_iterator,
        ),
        crate::object::PropertyAttributes::builtin(),
    );
    let iterator_proto = new_prototype(&iterator_prototype);
    install_proto_method(
        &iterator_proto,
        function_prototype,
        "next",
        0,
        super::js_segmenter::segments_next,
    );
    // Realm-internal intrinsic registry (keyed by the intrinsic
    // `Function.prototype`) so bindings resolve these prototypes regardless of
    // mutable global/namespace properties and across realms. The registry holds
    // `Weak` handles, so the realm global's sentinel keys below are the strong
    // owners that keep both prototypes alive for the realm's lifetime.
    crate::object::define_with_attributes(
        global,
        super::js_segmenter::SEGMENTS_PROTOTYPE_INTERNAL,
        Value::Object(segments_prototype.clone()),
        crate::object::PropertyAttributes::builtin(),
    );
    crate::object::define_with_attributes(
        global,
        super::js_segmenter::SEGMENT_ITERATOR_PROTOTYPE_INTERNAL,
        Value::Object(iterator_proto.clone()),
        crate::object::PropertyAttributes::builtin(),
    );
    crate::vm::register_intl_prototype(
        function_prototype,
        "SegmentsPrototype",
        &segments_prototype,
    );
    crate::vm::register_intl_prototype(
        function_prototype,
        "SegmentIteratorPrototype",
        &iterator_proto,
    );
}

fn install_display_names(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "DisplayNames",
        2,
        super::js_displaynames::display_names_constructor,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "of",
        1,
        super::js_displaynames::display_names_of,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_displaynames::display_names_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.DisplayNames");
}

fn install_relative_time_format(
    intl: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    let prototype = new_prototype(object_prototype);
    let constructor = install_constructor(
        intl,
        &prototype,
        function_prototype,
        "RelativeTimeFormat",
        0,
        super::js_relativetime::relative_time_format_constructor,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "format",
        2,
        super::js_relativetime::relative_time_format_format,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "formatToParts",
        2,
        super::js_relativetime::relative_time_format_to_parts,
    );
    install_proto_method(
        &prototype,
        function_prototype,
        "resolvedOptions",
        0,
        super::js_relativetime::relative_time_format_resolved_options,
    );
    with_supported(&constructor, function_prototype);
    define_to_string_tag(&prototype, "Intl.RelativeTimeFormat");
}

/// ECMA-402 §8.2.1 `Intl.getCanonicalLocales(locales)`.
fn get_canonical_locales(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let values: Vec<Value> = requested
        .into_iter()
        .map(|tag| Value::String(JsString::from_str(&tag)))
        .collect();
    make_array(vm, values)
}

/// ECMA-402 §8.2.1 `Intl.supportedValuesOf(key)`.
fn supported_values_of(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let key_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let key = vm.to_string(&key_value)?.to_lossy_string();
    let supported = super::supported_values::supported_values_of(&key).map_err(to_js_error)?;
    let values: Vec<Value> = supported
        .into_iter()
        .map(|value| Value::String(JsString::from_str(&value)))
        .collect();
    make_array(vm, values)
}

/// `Intl.Locale` constructor (§15.1.1).
fn locale_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // @trace REQ-BAOJS-037 AC1: a modern Intl constructor called without `new`
    // (NewTarget undefined) is the specified TypeError.
    let Some(new_target) = vm.constructing_new_target() else {
        return Err(JsError::type_error(
            "Constructor Intl.Locale requires 'new'",
        ));
    };
    // @trace REQ-BAOJS-037 AC2: OrdinaryCreateFromConstructor(NewTarget,
    // "%Intl.Locale.prototype%") — the instance prototype follows
    // NewTarget.prototype (extends / Reflect.construct custom newTarget), with
    // a non-object prototype falling back to the current realm's intrinsic.
    let object = super::js_support::create_intl_instance(vm, this, "Locale")?;
    let tag_value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let string_or_object = matches!(
        &tag_value,
        Value::String(_) | Value::Object(_) | Value::WeakObject(_) | Value::Function(_)
    );
    if !string_or_object {
        return Err(JsError::type_error(
            "Intl.Locale locale argument must be a string or object",
        ));
    }
    let tag = if let Some(tag) = super::js_locale::locale_instance_tag(&tag_value) {
        tag
    } else if let Value::String(text) = &tag_value {
        text.to_lossy_string()
    } else {
        vm.to_string(&tag_value)?.to_lossy_string()
    };
    let options_object = coerce_options(vm, arguments.get(1))?;
    // Tag well-formedness validation and the first UTS #35 canonicalization
    // precede the option getters (UpdateLanguageId runs after this check).
    let canonical_tag = super::locale::canonicalize(&tag).map_err(to_js_error)?;
    let options = super::js_locale::read_locale_options(vm, Some(&options_object))?;
    let record =
        super::locale::locale_record_from(&canonical_tag, &options).map_err(to_js_error)?;
    let id = super::js_locale::register_locale(record);
    super::js_support::set_instance_slot(&object, id, "Intl.Locale");
    Ok(Value::Object(object))
}

/// The `supportedLocalesOf` static method every Intl constructor carries.
pub(crate) fn install_supported_locales_of(
    constructor: &JsFunction,
    function_prototype: &ObjectRef,
) {
    define_function_builtin(
        constructor,
        "supportedLocalesOf",
        builtin_native_with_length(
            function_prototype,
            "supportedLocalesOf",
            1,
            supported_locales_of,
        ),
    );
}

fn supported_locales_of(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let requested = super::js_locale::canonicalize_locale_list(vm, arguments.first())?;
    let options = coerce_options(vm, arguments.get(1))?;
    let matcher = read_locale_matcher(vm, Some(&options))?;
    let filtered = super::locale::filter_locales(&requested, matcher).map_err(to_js_error)?;
    let values: Vec<Value> = filtered
        .into_iter()
        .map(|tag| Value::String(JsString::from_str(&tag)))
        .collect();
    make_array(vm, values)
}
