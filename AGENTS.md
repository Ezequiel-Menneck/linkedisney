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

## Model routing and token economy

- Use the installed `caveman` skill for concise chat and agent messages; keep code, docs, commands, review findings and technical qualifications complete.
- The main agent owns architecture, debugging, security, business logic, Rust ownership/concurrency decisions, edits to critical code, and final verification.
- For broad reads (roughly 350+ source lines or several files), repetitive code generation, and large test/build logs, delegate to `bulk_reader`, `code_writer`, or `log_analyzer` respectively; follow `.agents/skills/model-routing/SKILL.md`.
- Use `gpt-6-luna` with `high` reasoning for those roles. If project profiles are unavailable, explicitly request that model and effort from a native subagent, supplying its role instructions from `.codex/agents/` (the canonical location). If delegation/model selection is unavailable, complete the task directly with targeted reads; do not pretend delegation occurred.
- Delegate only when the expected savings exceed startup/coordination overhead. Do not delegate recursively, duplicate broad reads, or send raw file contents in the task or result. Verify exact relevant snippets before acting on findings.
