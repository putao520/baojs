# Spec Delta

## Purpose

Defines the compiler.rs modularization for baojs.

## ADDED Requirements

### Requirement: Compiler modularization

The system SHALL refactor compiler.rs into cohesive modules based on a prior function/symbol/callgraph inventory, with zero semantic, diagnostic, or instruction-sequence drift against the V29 baseline corpus.

#### Scenario: Zero drift

- **WHEN** modularized compiler runs the V29 corpus
- **THEN** output and diagnostics are byte-identical to the pre-modularization run