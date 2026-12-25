# Spec Delta — jit-shape-inline-cache

## Purpose

Defines the object-shape (hidden class) model and monotonic inline cache (IC) capability of baojs:
the architectural substrate that lets JIT-compiled code access object properties and elements at
shadow-class speed while keeping ECMAScript semantics exact.

## ADDED Requirements

### Requirement: Shape-identified property layout

The engine SHALL identify an object's property layout by a stable shape identity (hidden class)
whose key set and property offsets are shared between objects with the same property history; a
property read or write on an object whose shape matches a cached lookup SHALL be served without a
hash-map lookup, and any layout-changing operation (property add/delete/attribute change,
extensibility change, prototype change) SHALL produce a different shape identity (or invalidate
all cached shape assumptions via a monotonic shape epoch).

#### Scenario: monomorphic property read

- **WHEN** a hot loop reads `o.x` from objects that all have the same property history
- **THEN** after the first observed shape, the read resolves by offset from the cached shape without
  re-running the hash-map lookup, and returns the exact `Value` the interpreter would return
  (including `undefined` for a missing property)

#### Scenario: shape invalidation

- **WHEN** an object gains or loses a property, has an attribute changed (`Object.defineProperty`),
  its extensibility changes, or its `[[Prototype]]` changes
- **THEN** subsequent cached property accesses miss the IC and fall back to the exact ordinary
  `[[Get]]`/`[[Set]]` semantics; no stale value or offset is ever returned

#### Scenario: dictionary objects stay exact

- **WHEN** an object is a dictionary-mode object (e.g. after many deletes or non-ordinary
  definitions) or otherwise not cacheable
- **THEN** property access takes the ordinary slow path, and its observable behavior is identical
  to the interpreter

### Requirement: IC never caches object identity

An inline cache SHALL cache layout information only (shape identity, epoch, property offset); it
SHALL NOT cache an object pointer, and a cache hit SHALL be valid only while the epoch matches.

#### Scenario: IC miss on epoch change

- **WHEN** the global shape epoch advances after any layout change
- **THEN** every cached IC entry whose epoch differs is treated as a miss and re-learned from the
  helper path; the engine never reads through a stale offset

### Requirement: JIT/interpreter equivalence for shaped access

For every program accepted by the JIT, the value observed through the shaped/IC path SHALL be
bit-for-bit equal to the interpreter result, including accessor dispatch, Proxy traps, getters
and prototype-chain lookups.

#### Scenario: accessor and proxy through shaped access

- **WHEN** a property read hits an accessor property, a Proxy object, or a prototype-chain
  property with a getter
- **THEN** the IC misses (the fast path is not taken) and the exact ordinary algorithm runs, with
  the same getter invocation count and receiver as the interpreter
