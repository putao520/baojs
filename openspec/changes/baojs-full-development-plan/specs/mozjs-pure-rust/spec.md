# Spec Delta

## Purpose

Defines the mozjs pure-Rust replacement for baojs.

## ADDED Requirements

### Requirement: mozjs pure-Rust replacement

The system SHALL replace mozjs with the self-developed pure-Rust engine, maintaining the zero BOA dependency invariant (V29 BOA_HITS=0).

#### Scenario: Zero BOA

- **WHEN** cargo tree is checked
- **THEN** no boa_* crate appears in the dependency graph