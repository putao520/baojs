# Spec Delta

## Purpose

Defines the GcHandle arena and GC v1 acceptance with soak verification.

## ADDED Requirements

### Requirement: GC v1 and soak verification

The system SHALL provide GC v1 mark-sweep with GcHandle roots covering frames, registers, locals, cells, upvalues, and suspended continuation frames, verified by soak (final_active <= first_round_active + 8).

#### Scenario: Soak no leak

- **WHEN** the soak workload runs for 8 rounds
- **THEN** final_active <= first_round_active + 8