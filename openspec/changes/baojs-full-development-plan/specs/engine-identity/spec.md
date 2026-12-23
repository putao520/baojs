# Spec Delta

## Purpose

Lets baojs claim and maintain its identity as a self-developed pure-Rust JavaScript engine replacing MOZJS, with the BOA series banned, under the user's standing ruling.

## ADDED Requirements

### Requirement: Self-developed pure-Rust JavaScript engine replacing MOZJS

The system SHALL implement a self-developed pure-Rust JavaScript engine replacing MOZJS, with zero dependency on the BOA series of crates.

#### Scenario: BOA ban verified

- **WHEN** `cargo tree -p baojs-interpreter` is run on a clean build
- **THEN** no boa_* crate appears in the dependency graph (BOA_HITS=0)

#### Scenario: Engine identity

- **WHEN** the baojs binary starts and evaluates a script
- **THEN** it runs as a self-developed engine, not as a BOA wrapper