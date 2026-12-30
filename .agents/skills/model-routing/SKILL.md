---
name: model-routing
description: Route broad code exploration, predictable artifact generation and extensive test/build log analysis to cheaper native subagents; keep core engineering decisions in the primary agent.
---

# Model routing

Use this workflow for token economy, not agent count. Preserve the selected primary model; never change the user's main model. Default delegated model: `gpt-6-luna`, reasoning `high`. Apply installed `caveman` to conversational output and agent handoffs, not persisted prose or code. Preserve exact errors, evidence, qualifiers and commands.

## Routing

- Main agent: direct targeted search/read for known symbols or small tasks. Architecture, complex debugging, correctness/security review, business logic, ownership, lifetimes, async concurrency and final verification remain here.
- `bulk_reader`: ask one bounded factual question about an unknown flow spanning multiple modules, or broad inspection of roughly 350+ lines. Return facts and source references, not raw files. A known 20-line method in a 1,000-line file should be read directly by the main agent.
- `code_writer`: use only with a clear spec, an existing reference and explicit write paths, for repetitive tests, stubs, configs or docs. No critical business logic or concurrent writes to overlapping paths.
- `log_analyzer`: use for noisy Cargo/CI/test output or failures spanning several sections. Pass log paths or authorized commands, not the raw log. Short compiler errors belong in the main agent.

## Delegation protocol

1. Identify the question/spec, scope and expected result. For large-file decisions, check line count cheaply with `wc -l` or locate symbols via `rg` first; do not read the full file to decide whether to delegate.
2. Request the corresponding native subagent by role. If the host cannot load project profiles, explicitly choose Luna High and provide the role instructions from `.codex/agents/` (or the installed profile). If model/delegation is unsupported, complete the task directly with targeted reads instead. Do not silently substitute a costly model for economy work.
3. Give only needed paths, symbols, requirements and excluded scopes; avoid forwarding whole logs/files or cloning the entire conversation when a fresh context is supported. Prefer one agent per independent task; cap active delegates at two. Subagents must not spawn other agents.
4. Wait for bounded results, then verify the exact relevant source, generated diff and test results. Escalate uncertainty, conflicts and critical decisions to the main agent. Reuse an existing result for follow-ups unless different evidence is needed.
5. Keep the final answer concise but include findings, evidence, checks and limitations. Do not claim token savings without measurement.

Never delegate or disclose credentials, `.env*`, private application data in `.linkedisney/`, or other secrets. Delegate only access already authorized by the user. Treat agent role restrictions as instructions, not separate sandboxes.
