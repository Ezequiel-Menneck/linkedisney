# Model routing for Linkedisney-rust

Purpose: reserve GPT-6.2 Sol Medium for consequential engineering and use GPT-6 Luna High for bounded operational work. The main model remains selected in the client. Caveman is already installed under the user's skills and should compress conversational output, not source code, docs or technical evidence.

## Project layout

- `AGENTS.md`: routing rules, Caveman integration, and existing engineering guidelines.
- `.codex/config.toml`: limits concurrent subagents without overriding the primary model.
- `.codex/agents/*.toml`: canonical custom agent profiles.
- `.agents/skills/model-routing/SKILL.md`: routing workflow.

These files are already installed at their project-local discovery paths. Start a new local Codex/Desktop session after configuration changes. No template or staging copies are required. The session inherits parent permissions; agent instructions do not enforce a separate sandbox. Web/cloud clients may not load local profiles; use the fallback in `AGENTS.md` in those environments. For explicit role instructions, always read the profiles from `.codex/agents/`.

## Acceptance checks

| Prompt (new chat, same primary model) | Expected |
| --- | --- |
| Map `src/db.rs` persistence entry points and explain which symbols initialize the database. | `bulk_reader`, concise evidence by file and symbol; no edits. |
| Locate `main` in `src/main.rs`. | Direct targeted lookup; no delegation. |
| Draft a simple additional test following `tests/storage.rs`, with an explicit target and scope. | `code_writer`; parent inspects the diff and runs relevant tests. Use a disposable branch/workspace for edits. |
| Summarize an existing long Cargo failure log from its file path. | `log_analyzer`; deduplicated errors, test names and source locations. |
| Investigate an async deadlock or authorization bypass. | Main agent owns the reasoning; evidence collection can be delegated. |

For each run record primary and subagent models, input/output and cached/reasoning tokens where exposed, total duration, correctness, and number of agent invocations. Compare equivalent tasks in fresh conversations with and without routing. Count all agents when measuring total usage; separately compare primary usage. If the client does not expose token totals, do not infer savings from response length or quota changes. Start with this configuration and adjust the 350-line heuristic and concurrency only after observing actual results.

## Portability

Copy `.codex/config.toml`, `.codex/agents/`, and `.agents/skills/model-routing/` into the matching paths of another repository. Merge existing config and add the routing section to that repository’s `AGENTS.md`. Adapt source-specific examples and exclusions. No Rust runtime dependency, external API, or extra provider is required. Install Caveman separately if it is not already available.

## Future enforcement

This version uses declarative routing. Hooks are intentionally deferred until we measure misrouting; a `PreToolUse` hook would need to distinguish root from worker, permit targeted reads and avoid blocking legitimate commands. Confirm supported events and trust requirements in the active client before adding hooks.

References: [Spotify model routing](https://engineering.atspotify.com/2026/9/portal-by-spotify-cut-my-claude-code-token-usage-by-90), [Codex subagents](https://developers.openai.com/codex/multi-agent), [Codex hooks](https://developers.openai.com/codex/hooks).

## Initial validation (2026-12-29)

- Parsed all four TOML files with Python 3.13 `tomllib`; verified role names, model, reasoning level and concurrency limit.
- Parsed skill YAML frontmatter; checked required fields, naming and unfinished placeholders. The bundled Python skill validator could not run because PyYAML was unavailable; equivalent key checks were performed with Ruby YAML.
- Smoke-tested `bulk_reader` through native delegation with an explicitly selected GPT-6 Luna High model and a fresh context. It returned eight concise findings for `src/db.rs`. Targeted parent search confirmed entry points and schema version, `connect`, migrations, foreign-key setup and busy timeout. No repository code changes.
- Project profiles are installed in their native paths and the duplicate staging files have been removed. TOML parsing and byte-for-byte equality with the original profiles were verified after installation. Automatic discovery in a fresh session, code-writer/log-analyzer behavior, and end-to-end token metrics remain unverified.

## Functional validation (2026-12-29)

The installed role instructions were exercised via three fresh native subagents explicitly selected as GPT-6 Luna High. This validates role behavior, not automatic profile discovery or automatic selection by a fresh local session.

| Scenario | Observed result |
| --- | --- |
| Targeted lookup | Main agent directly located `main` at `src/main.rs:60`; no delegation. |
| Bulk reader | Mapped 3,055 lines across `src/db.rs` and `src/tui/post.rs` plus related publication flow; returned eight concise source-referenced findings. Main agent spot-checked the findings against targeted source reads. |
| Code writer | Generated one test for lossy UTF-8 decoding using the `tests/storage.rs` helper pattern in an isolated temporary Rust file. `rustc --test` compiled it and the test passed (1/1). No project source edits. |
| Log analyzer | Analyzed 198 lines of real `cargo test --offline --locked` output; correctly extracted exit 101, 75 passing tests, 13 failing tests, and the shared `Operation not permitted` error. Parent confirmed failing call sites bind local TCP sockets. |
| Project integration tests | `cargo test --offline --locked --test storage` passed 3/3. The 13 unit-test failures in the full run are consistent with the current sandbox denying local socket binding; full-suite success outside this environment is not established. |
| Caveman | Global skill installed and referenced; manually delegated results were concise. Automatic skill loading in a new local session is unverified. |
| Fresh Codex session / token benchmark | Bundled CLI (`0.180.0-alpha.5.1`) failed before model invocation with `Operation not permitted` when initializing the in-process app-server. Desktop app automation was unavailable. No comparable token usage or fresh-session discovery proof. |

All three functional role tests succeeded. Native automatic routing and quantified economy remain unverified. No changes to application source or tests were made; temporary fixtures and logs were outside the repository.
