# Spec Delta

## Purpose

Defines the engine-surface small-cluster sweep for baojs.

## ADDED Requirements

### Requirement: Engine-surface small-cluster sweep

The system SHALL complete the engine-surface small cluster (for-in/of assignment target, object accessor, tagged template, in operator, array hole) with ECMA-262 normative semantics; two cut-out clusters (parser-scope, GC-aware accessor) are registered as deferred.

#### Scenario: No new test262 fail

- **WHEN** the sweep lands
- **THEN** no new test262 fail is introduced beyond the V29 registered 34/94 baseline accounting