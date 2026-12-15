# T3 Code 0.1.16

ForgeCrade opens T3 through its public CLI in a separate process. The Rust adapter validates the declared flags, sends one scoped turn, correlates list and detail responses, verifies the Git worktree independently and records a bounded result. The application supplies an exact input SHA and the current fencing lease. An existing intent confers observation only, even after a timeout or transport restart. Legacy intent and receipt records retain their field names and branch naming. A truncated legacy receipt can only be repaired from matching provider and Git evidence when every existing byte matches.

The Linux sidecar owns the namespace and the private Unix socket. It starts the externally supplied T3 0.1.16 bundle using Bubblewrap with private PID, mount and network namespaces. Its internal loopback port belongs to T3 and is invisible to the desktop UI. The sidecar exposes only a finite CLI command set. T3 launches the deterministic Rust fixture as its Codex process. Only the disposable project and runtime directories are mounted writable. The process receives no ambient environment, external network interface, host home or credentials. A repository with configured remotes is refused. No Python or Node.js is needed by ForgeCrade's transport or peer.

Package `forgecrade-t3-sidecar` only for Linux. It is an internal executable supplied to `OfflineT3Session::launch` or `launch_m2`. The user supplies a verified external T3 bundle separately. One supervisor owns the state lock through process reaping, including cancellation during startup and a dropped application handle. Invoice and M2 have separate state profiles. M2 registers its disposable project explicitly, uses `gpt-5.2`, the exact `factory/m2/task` branch and a single synthetic evidence write. Portable Rust can validate the original public M2 tuple and archived snapshots. Only Linux has a verified launcher.

The Labs port checks help for the six public commands and validates archived approval and cancellation snapshots against exact workflow, thread, question and checkpoint identities. The local adapter keeps Labs disabled. Workflow activation and executable workflow loading still require a separately approved product path through the pinned T3 runtime. The historical fixture uses T3's TypeScript workflow DSL.

The Rust Codex bridge checks the lease, checkout, permission profile, RPC correlation, allowed CONNECT authority and interrupt framing. This code never starts a live process. The remaining live path needs an isolated Codex launcher and an audited egress relay. The process boundary can be exercised offline with a substitute binary and a synthetic credential file. Such a test should verify that the launcher exposes only the intended worktree files, that tools cannot read the credential or open unapproved network connections, that malformed handshake frames close the channel and that interruption ends only the bound turn. A loopback-only fake relay can validate the allowlist without external traffic. Real sign-in, service model availability and behavior of remote turns need a separate qualification. The runtime fails closed for this path until these guarantees exist.

## Verification

Run the portable suite and lint checks from the workspace.

```sh
cargo test --locked -p forgecrade-t3
cargo clippy --locked -p forgecrade-t3 --all-targets -- -D warnings
```

The optional integration uses the Linux T3 bundle at the externally supplied path, an empty temporary repository and a networkless fixture.

```sh
FORGECRADE_TEST_T3_BUNDLE=/absolute/path/to/verified/t3-bundle \
  cargo test --locked -p forgecrade-t3 --test offline_t3 -- --ignored
```

The optional integrations covered native T3 process startup, public CLI discovery, Invoice dispatch and recovery after receipt loss, terminal cancellation, one owner through concurrent startup and runtime reaping, and M2 artifact recovery after restart. The default suite also covers lease loss, duplicate run ownership, scope mismatch, partially written receipts, read-only snapshot inspection and Labs checkpoint consistency. The shared [scope corpus](tests/data/bridge-scope.json) compared 12 synthetic requests with the legacy `request_scope` contract. Both implementations accepted 2 and refused 10. Separate Rust tests cover stronger refusal rules, including lease expiry and attempts to send a second turn. No provider credentials or real inference were used.
