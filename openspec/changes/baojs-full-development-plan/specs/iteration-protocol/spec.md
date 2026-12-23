# Spec Delta

## Purpose

Defines the iterator protocol and lazy consumption contract.

## ADDED Requirements

### Requirement: Iterator protocol with lazy consumption

The system SHALL implement Symbol.iterator/Symbol.asyncIterator with lazy next() consumption and IteratorClose on premature exit.

#### Scenario: Lazy for-of

- **WHEN** for-of iterates a generator
- **THEN** elements are consumed one at a time via next() and not pre-materialized

#### Scenario: Iterator close on break

- **WHEN** a for-of loop exits early via break
- **THEN** IteratorClose is invoked on the iterator