# Spec Delta

## Purpose

Defines the ES2020 semantics surface (closure, prototype, exception, class, RegExp, Map/Set, Proxy/Reflect, iteration) for baojs.

## ADDED Requirements

### Requirement: ES2020 semantics surface

The system SHALL implement the ES2020 semantics surface (closure, prototype chain, exception handling, class, RegExp, Map/Set, WeakMap/WeakRef, Proxy/Reflect, iteration protocol) per ECMA-262 11th Edition, with unsupported sub-features explicitly disclosed.

#### Scenario: V29 baseline preserved

- **WHEN** the full wave lands
- **THEN** the V29 language baseline (positive 1,073 / fail 34 / engine-surface 94 / parse-negative 4,250-0) is not regressed