# No check stops accept-any TLS verifiers

- **Severity:** Medium. **Effort:** Small. **Confidence:** High. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-11-28, from branch `calummoore/rust-agent-runner-normalization-93nr`, option C of review finding 143 of round 3. The round 3 check added C as the wider fix and marked it as a check for the whole class. The round 3 final calls sent it to the user as a follow-up item only. Option A of that finding is in `plans/follow-ups/wss-dialer-has-no-certificate-test.md`.
- **Location:** A new `clippy.toml` at the workspace root. The repository has no Clippy configuration and no `[workspace.lints]` table in `Cargo.toml`. `crates/runner-transport/src/tls.rs:14`, `connector`. `crates/runner-update/src/feed.rs:23`, `Feed::new`, with the `reqwest` client at `:34`. `crates/runner-sidecar/src/http.rs:16`, `client`, which `crates/runner-cli/src/main.rs:121` and `crates/runner-sidecar/src/lib.rs:45` use. `xtask/src/check.rs:15` to `:26`, the Clippy step of the gate.
- **Reason:** The guard is a new lint that fails the gate, and the user reserves each new lint and each check for a whole class.

- **Terms:**
  - **Accept-any verifier:** a TLS certificate verifier that accepts a certificate that the trust roots did not sign, or one for another host name.
  - **`disallowed-methods`:** a Clippy setting in `clippy.toml`. The lint `clippy::disallowed_methods` then flags each call of a listed method.
- **Background:**
  - The runner process has three TLS clients. `tls::connector` in `runner-transport` builds the `wss` client, which sends the runner token after the handshake. `Feed::new` in `runner-update` builds the HTTPS client of the update feed.
  - The third is `http::client` of `runner-sidecar`. The runner uses it for the Git credential gateway, and it sends the turn token there as a bearer header, at `crates/runner-sidecar/src/git/client.rs:38`. The sidecar binary uses the same client for its model gateway.
  - The first two build a `rustls` `ClientConfig` by hand, with the `ring` provider, the trust roots of `rustls-native-certs`, and no custom verifier. The sidecar client uses the default `rustls` setup of `reqwest`, with the `aws-lc-rs` provider and `rustls-platform-verifier`.
  - In `rustls` 0.23.46, a custom verifier needs `ConfigBuilder::dangerous` with `DangerousClientConfigBuilder::with_custom_certificate_verifier`, or `ClientConfig::dangerous` with `DangerousClientConfig::set_certificate_verifier`.
  - In `reqwest` 0.13.5, `ClientBuilder::danger_accept_invalid_certs` and `ClientBuilder::danger_accept_invalid_hostnames` skip checks. `tls_danger_accept_invalid_certs` and `tls_danger_accept_invalid_hostnames` do the same.
  - A scratch probe on 2026-11-28 ran Clippy 0.1.95, the pinned toolchain, with these eight full paths in a `clippy.toml`. Clippy resolved each path, and it flagged calls made through the re-export `tokio_rustls::rustls`. A crate with neither `rustls` nor `reqwest` got no warning.
  - In the same probe, a path with a wrong method name got the warning `` `rustls::ClientConfig::not_a_method` does not refer to a reachable function ``. `-D warnings` did not make that warning an error.
  - The gate runs `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, so each Clippy warning fails it.
  - The `decisions-and-findings` skill reserves a new lint and a test for a whole class of defects for the user.
- **Problem:** No check stops a change that installs an accept-any verifier in a TLS client of the workspace. The current tests also pass with such a verifier, and the regression test of `plans/follow-ups/wss-dialer-has-no-certificate-test.md` will cover only the `wss` dialer.
- **Impact if no action:** A change in any crate can make the runner send its runner token or a turn token to an endpoint that it did not verify, or trust an update feed that it did not verify, while the gate stays green.
- **Root question:** How can the repository stop each TLS client of the workspace from accepting a certificate that it did not verify?
- **Options:**
  - **C.** Add a `clippy.toml` at the workspace root with a `disallowed-methods` entry for each of these eight paths, each with a reason that names the verification requirement:
    - `rustls::ConfigBuilder::dangerous`
    - `rustls::ClientConfig::dangerous`
    - `rustls::client::danger::DangerousClientConfigBuilder::with_custom_certificate_verifier`
    - `rustls::client::danger::DangerousClientConfig::set_certificate_verifier`
    - `reqwest::ClientBuilder::danger_accept_invalid_certs`
    - `reqwest::ClientBuilder::danger_accept_invalid_hostnames`
    - `reqwest::ClientBuilder::tls_danger_accept_invalid_certs`
    - `reqwest::ClientBuilder::tls_danger_accept_invalid_hostnames`

    A test that needs one of them allows the lint at that call with `#[expect(clippy::disallowed_methods, reason = "...")]`. Check that `cargo clippy` prints no warning that a path does not refer to a reachable function, because `-D warnings` does not catch it. A later `rustls` or `reqwest` release can add a dangerous method that the list misses. Effort: Small.
- **Left out:**
  - Changing nothing leaves each new client, and each change of the two clients, to review alone. It fails the goal.
  - A text search in `xtask` for the method names finds the calls, but it also hits other names, such as `dangerous_extract_secrets`, and it is one more custom check to keep in `xtask`. Clippy resolves each path to its definition with no custom code, so it is better on every point.
  - A test that dials every TLS client with an untrusted certificate misses each client that the test does not list. It is also a test for a whole class.
  - The shared setup of `plans/follow-ups/update-feed-repeats-the-tls-setup.md` removes the second copy of the setup. It does not stop a new call of a dangerous method, and that item applies it anyway.
  - So one approach covers each current and each future client.
- **Wider fix:** C. It is the check for the whole class.
- **Previous examples:** None found. The repository has no Clippy configuration yet.
- **Related:**
  - `plans/follow-ups/wss-dialer-has-no-certificate-test.md`: same finding. That item adds the regression test of the `wss` dialer, and this item guards every client.
  - `plans/follow-ups/update-feed-repeats-the-tls-setup.md`: same code. With one shared setup, the lint and the test both guard one place.
  - `plans/follow-ups/no-mutation-pass-for-security-checks.md`: same kind of choice. Both items propose a check for a whole class of security defects, which the user reserves.
- **Recommendation:** C. One configuration file guards every crate, also a crate that a later change adds, and the gate already runs Clippy.
- **Action:** ask the user, because C adds a lint that fails the gate, and the user reserves each new lint.
