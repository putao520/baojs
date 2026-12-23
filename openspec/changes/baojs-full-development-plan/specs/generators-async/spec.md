# Spec Delta

## Purpose

Provides generator state machines and async/await execution with microtask checkpoint semantics.

## ADDED Requirements

### Requirement: Generators and async/await execute with microtask checkpoint

The system SHALL compile generators as state machines and execute async/await with microtask checkpoint draining per ECMA-262 §8.1.7.3.

#### Scenario: Generator state machine

- **WHEN** a generator function is called
- **THEN** it returns a generator object and execution suspends at each yield until next()

#### Scenario: Async await microtask

- **WHEN** an async function awaits a Promise
- **THEN** microtasks are drained at checkpoint boundaries, not on every nested return