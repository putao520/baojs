# Spec Delta — jit-global-value-cache

## Purpose

Global binding inline cache covering every value kind (Number, Object, String, Array,
Function), so hot loops re-read and re-write globals through the cached property slot
instead of full lookup — the measurable floor behind five of the frozen 6.2 gate lines.

## ADDED Requirements

### Requirement: Global binding read returns the cached data slot

A read of an existing global data binding SHALL resolve through the cached shape offset
when the current shape id and layout epoch match the cached entry, and SHALL be bit-identical
to the ordinary global-read algorithm in every observable case, including identity of
objects, functions, and heap-allocated string values.

#### Scenario: object global read in a hot loop
- **WHEN** a loop repeatedly reads an object global and mutates the object through property access
- **THEN** each iteration reads the same cached slot (the value must remain the same object), and
the results equal the interpreter's per-iteration results

#### Scenario: global binding replaced by assignment
- **WHEN** a global value is assigned a new value between loop iterations
- **THEN** the next read observes the new value and re-learns the cache on the following access

#### Scenario: global binding deleted
- **WHEN** the global property is deleted from the global object and re-read
- **THEN** the read follows the ordinary global-read algorithm (undefined or throws per
language semantics) and re-learns the cache for the new shape

### Requirement: Global binding write updates the cached data slot

A write to an existing global data binding SHALL write the value into the cached slot when
the shape and epoch match, and SHALL re-learn the cache on any layout change; a write that
would land in dictionary mode or hit an accessor SHALL follow the ordinary write algorithm
and re-derive the cache.

#### Scenario: string global append chain
- **WHEN** a loop appends a literal to a string global (e.g. `s = s + "ab"`)
- **THEN** the write updates the string global's slot, the concatenation semantics match the
interpreter, and repeated appends keep the accumulated string equal to the interpreter's result

#### Scenario: function callee global read
- **WHEN** a hot loop calls a function stored in a global (e.g. `v = inc(v)`)
- **THEN** each call resolves the callee through the cached slot, produces identical results
to the interpreter, and re-learns if the global is rebound to a different function

### Requirement: Cache hit path does no key construction or hash lookup

An IC hit SHALL compare the cached entry (shape id, layout epoch, and property offset) and
access the slot directly, with no `PropertyKey` construction, no prototype walk, and no
hash-map lookup on the hit path.

#### Scenario: monomorphic repeated access
- **WHEN** the same property or global is accessed repeatedly with the same shape
- **THEN** the hit path performs only a shape/epoch comparison and a slot access

#### Scenario: shape change forces re-learn
- **WHEN** an object gains, loses, or re-descriptions a property or its layout changes
- **THEN** the cache entry is invalidated by the epoch/shape change, and the next access
follows the ordinary algorithm and re-learns the entry with the new offset

#### Scenario: global rebound to a different value kind
- **WHEN** a global previously holding a number is reassigned an object, string, or function
- **THEN** the next read/write follows the ordinary algorithm and re-learns the new slot
