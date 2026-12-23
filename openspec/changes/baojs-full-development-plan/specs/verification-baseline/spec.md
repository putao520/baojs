# Spec Delta

## Purpose

Defines the verification baseline (PRD→SPEC design, OpenSpec plan, test262 corpus, performance gates) for baojs.

## ADDED Requirements

### Requirement: Verification baseline

The system SHALL maintain the verification baseline: PRD→SPEC design completed, OpenSpec propose full development plan created, test262 fixed revision (169bb1606b2fa39589677883e833eb5ebf210cd9, 5,451 paths) as corpus, performance gates (>=10x boa, >=0.5x SM153) as target thresholds.

#### Scenario: Baseline intact

- **WHEN** wave closes
- **THEN** V29 language baseline is not regressed and BOA_HITS=0