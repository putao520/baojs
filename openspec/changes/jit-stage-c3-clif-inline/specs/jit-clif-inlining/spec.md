# Spec Delta — jit-clif-inlining

## Purpose

Defines when the optimizing compiler may inline property access, element access and
monomorphic call dispatch into generated code, and the deoptimization contract that
keeps the result semantically identical to the interpreter.

## ADDED Requirements

### Requirement: Property access inlines behind a shape guard

A named-property read or write whose inline cache holds a shaped own-data slot SHALL be
compiled to a shape-id comparison followed by a slot access at the cached offset. Any
mismatch SHALL transfer to the ordinary `[[Get]]` / `[[Set]]` path before any side effect.

#### Scenario: monomorphic property loop
- **WHEN** a loop reads and writes the same property of an object whose shape is unchanged
- **THEN** every iteration performs the guard and the slot access without a helper call for
the hit case, and the result equals the interpreter's

#### Scenario: shape change mid-loop
- **WHEN** the object gains, loses, or re-describes a property during the loop
- **THEN** the guard fails, the ordinary algorithm runs, and the access is re-learned

### Requirement: Dense numeric arrays skip per-element type checks

An element read or write on a dense array whose elements are all numbers SHALL access the
element storage directly; holes, non-number elements, or a changed representation SHALL
fall back to the ordinary element algorithm.

#### Scenario: dense numeric index loop
- **WHEN** a loop writes and reads a dense array of numbers by integer index
- **THEN** each access goes through the direct path and produces the interpreter's values

#### Scenario: hole or non-number element
- **WHEN** the array contains a hole or a non-number element at the accessed index
- **THEN** the ordinary element algorithm runs and the result is unchanged

### Requirement: Monomorphic call sites dispatch directly

A call site whose feedback shows one callee SHALL jump to that callee's compiled entry or
interpreter entry directly; a different callee SHALL take the ordinary call path.

#### Scenario: repeated same-callee calls
- **WHEN** a loop calls the same function repeatedly
- **THEN** the call resolves without a tier lookup and the result equals the interpreter's

#### Scenario: callee replaced
- **WHEN** the callee binding is replaced by a different function
- **THEN** the ordinary call path runs and subsequent calls follow the new callee

### Requirement: Inlined accesses preserve interpreter semantics

Every inlined property, element or call path SHALL produce results identical to the
interpreter whenever it applies, and SHALL transfer to the ordinary algorithm before any
observable side effect whenever a guard fails.

#### Scenario: differential parity
- **WHEN** the same script runs interpreted and compiled
- **THEN** the observable results and exceptions are identical
