# Code Review Guidelines

## General

- Write review comments in Brazilian Portuguese.
- Prioritize correctness, maintainability and performance.
- Identify regressions and unintended behavioral changes.
- Avoid unnecessary abstractions and overengineering.

## Rust

- Flag unnecessary clones and allocations.
- Flag unjustified unwrap() and expect() calls.
- Check ownership and borrowing patterns.
- Identify blocking operations in async contexts.
- Check error propagation and error handling.
- Identify potential deadlocks and race conditions.

## Architecture

- Enforce separation of concerns.
- Check dependency direction.
- Identify duplicated business logic.
- Preserve existing architectural boundaries.

## Testing

- Identify missing unit and integration tests.
- Check edge cases and failure scenarios.
- Flag changes that break existing contracts.

## Review Format

- Explain the problem.
- Explain its practical impact.
- Provide a concrete fix when possible.
