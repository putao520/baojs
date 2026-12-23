# Spec Delta

## Purpose

Defines the Intl (ICU4X 2.3) and ECMAScript Modules capability for baojs (P4).

## ADDED Requirements

### Requirement: Intl and Modules capability

The system SHALL provide Intl (ICU4X 2.3 direct) and ECMAScript Modules (record/link/live binding/cyclic TDZ) as P4 capabilities, with host loader strategy separated from language semantics.

#### Scenario: Module cyclic TDZ

- **WHEN** a cyclic module graph accesses an uninitialized export during initialization
- **THEN** a ReferenceError is thrown (TDZ)