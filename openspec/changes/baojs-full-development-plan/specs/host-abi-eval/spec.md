# Spec Delta

## Purpose

Defines the host capability and embedded ABI evaluation for baojs (P5, evaluation only, no actual integration).

## ADDED Requirements

### Requirement: Host capability and embedded ABI evaluation

The system SHALL provide an evaluation of host capabilities and embedded ABI mapping (JSContext/Realm/root handles/GC callbacks/exception propagation) for baojs, without actual integration; actual servo integration remains a constitution-level separate ruling.

#### Scenario: Evaluation only

- **WHEN** host capability evaluation is requested
- **THEN** it produces a documented ABI correspondence table without modifying bao main tree