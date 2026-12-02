# Live turns through the sidecar are unverified

- **Kind:** Post-merge task.
- **Added:** 2026-12-01, from `calummoore/rust-agent-runner-normalization-93nr`, the post-merge task of the agent runner extraction plan.
- **Location:** None.
- **Reason:** The task needs real Claude and OpenAI logins and a sandbox, which no gate or CI run has.

- **Terms:**
  - **Sidecar:** `agent-runner-sidecar`, which holds the real logins and swaps each signed turn token for the login on each model request.
  - **Live test:** a test behind the `live` Cargo feature and `#[ignore]`, which starts the real `claude` or `codex` program.
- **Background:** The runner drives Claude Code 2.1.318 over stream-json and Codex 0.170.0 over App Server JSON-RPC. Every default test uses fake programs and loopback fakes of the providers. The two live smoke tests in `crates/runner-agents/tests/` passed once against a loopback gateway with fixture tokens and no outside network. No test has sent a model request through the sidecar to Anthropic or OpenAI with a real login.
- **Task:** In a sandbox, start `agent-runner-sidecar` with one real Claude login and one real ChatGPT or OpenAI login, as `docs/sidecar-stores.md#first-sign-in` says. Start `agent-runner run` against a backend built on `runner-receiver`. Send one Claude turn and one Codex turn. Check that each turn streams a reply, ends once, revokes its token at the end, and that the sidecar refuses the token afterwards. Also run `agent-runner measure` once on a freshly resumed host, as `docs/deployment.md` says.
- **Impact if no action:** A gap between the fake programs and the real ones, or between the fake providers and the real APIs, ships unseen.
- **Needs:** The merged change, a sandbox, a real Claude login, and a real OpenAI login.
- **Related:** `plans/follow-ups/record-live-usage-fixtures.md`: same needs. That task also needs real logins on a trusted machine and a running `agent-runner-sidecar`, so one session can do both.
- **Done when:** Both turns finish through the sidecar with a real login, both tokens are refused after their turns, and the result is recorded in the pull request or issue that closes this item.
