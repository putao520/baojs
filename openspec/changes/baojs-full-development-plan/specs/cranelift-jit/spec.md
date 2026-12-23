# Spec Delta

## Purpose

Defines the Cranelift JIT tier-1 and tiering capability for baojs (P3).

## ADDED Requirements

### Requirement: Cranelift JIT tier-1 and tiering

The system SHALL provide Cranelift tier-1 JIT with hot-count tiering and deoptimization, with farm-same-machine performance gates (>=10x boa, >=0.5x SM153 Baseline) as target thresholds, not measured results.

#### Scenario: JIT equivalence

- **WHEN** a function is JIT-compiled
- **THEN** its output matches the interpreter output on the frozen test262 subset