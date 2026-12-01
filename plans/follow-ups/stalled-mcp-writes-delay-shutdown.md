# Stalled MCP writes can delay shutdown

- **Severity:** Medium. **Likelihood:** Rare. **Effort:** Small. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from `calummoore/secrets-approved-runs-and-backend-tools-f56z`, finding 5.
- **Location:** `crates/runner-core/src/secrets/mcp.rs:133`, `crates/runner-core/src/secrets/framing.rs:44`.
- **Reason:** The defect requires a client to leave stdout open without draining it while closing stdin.

- **Terms:**
  - **MCP proxy:** The `agent-runner mcp` process that relays calls to the runner.
  - **Private socket:** The Unix socket on which the runner authenticates each agent process.
- **Background:** `StdioMcp::serve` shuts down in-flight calls at stdin EOF in `crates/runner-core/src/secrets/mcp.rs:94`. A private socket connection closes when its call task ends. `crates/runner-core/src/secrets/socket.rs:94` uses peer closure to cancel the associated work.
- **Problem:** The proxy awaits `write_frame` at `crates/runner-core/src/secrets/mcp.rs:133` after the read select. A blocked write or flush in `framing.rs:44` and `framing.rs:45` delays any further input read.
- **Impact if no action:** The proxy can keep calls alive while its client waits for shutdown. A pending request can still be approved after its client leaves.
- **Root question:** How does the proxy act on client input during a blocked reply?
- **Options:**
  - **A.** Poll input and output together. Retain the current write position and bound any queued replies. This adds write state to the proxy. Test EOF with a blocked writer and an outstanding call in the existing `crates/runner-core/tests/scenarios/secrets/client.rs` harness. Effort: Small.
  - **B.** Share inherited-pipe handling with `crates/runner-transport/src/stdio.rs` and supervise proxy input and output independently. This changes the shared transport interface. Effort: Medium.
  - **C.** Watch for closure of the inherited input descriptor while a reply is pending. Validate Linux and macOS readiness and retain input polling for in-memory clients. This adds a shutdown signal to the embedder interface. Effort: Medium.
- **Left out:** A timeout delays cancellation and adds a reply deadline.
- **Wider fix:** None. The shared runner transport already has independent reads and writes. This case needs supervision of I/O in the MCP proxy.
- **Previous examples:** `0e30b63` shares inherited pipe and socket handling in `crates/runner-transport/src/stdio.rs`.
- **Related:**
  - `plans/follow-ups/git-reply-test-bypasses-the-close-barrier.md`: same shutdown path. When the proxy closes its socket connection, `serve_peer` at `crates/runner-core/src/secrets/socket.rs:94` cancels the request, while the request holds the work guard that that item tests.
- **Recommendation:** A. It acts on input closure and cancellation notifications while a reply is blocked.
- **Action:** Fix after merge, apply A, because blocked stdout during input closure is an unusual client state.
