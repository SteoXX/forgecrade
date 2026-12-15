# T3 Code 0.1.16

ForgeCrade opens T3 through its public CLI in a separate process. The Rust adapter validates the declared flags, sends one scoped turn, correlates list and detail responses, verifies the Git worktree independently and records a bounded result. The application supplies an exact input SHA and the current fencing lease. An existing intent confers observation only, even after a timeout or transport restart. Legacy intent and receipt records retain their field names and branch naming. A truncated legacy receipt can only be repaired from matching provider and Git evidence when every existing byte matches.

The Linux sidecar owns the namespace and the private Unix socket. It starts the externally supplied T3 0.1.16 bundle using Bubblewrap with private PID, mount and network namespaces. Its internal loopback port belongs to T3 and is invisible to the desktop UI. The sidecar exposes only a finite CLI command set. T3 launches the deterministic Rust fixture as its Codex process. Only the disposable project and runtime directories are mounted writable. The process receives no ambient environment, external network interface, host home or credentials. A repository with configured remotes is refused. No Python or Node.js is needed by ForgeCrade's transport or peer.

Package `forgecrade-t3-sidecar` only for Linux. It is an internal executable supplied to `OfflineT3Session::launch`. The user supplies a verified external T3 bundle separately. Live Codex, the older standalone M2 T3 session profile and Labs workflow dispatch still require migration or requalification. The Rust bridge implements the lease, checkout, permission, RPC binding, egress authority and interrupt contracts. A live launcher with equivalent process containment and a qualified egress broker is still required. Windows and macOS compile the portable observation and protocol code. They have no qualified runtime launcher.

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

The two tests covered native T3 process startup, public CLI discovery, dispatch to the offline peer, recovery of the original turn after removing the local receipt and restarting T3, and cancellation confirmed by terminal runtime status. The default suite also covers lease loss, duplicate run ownership, scope mismatch, partially written receipts and repeated decisions. The shared [scope corpus](tests/data/bridge-scope.json) compared 12 synthetic requests with the legacy `request_scope` contract. Both implementations accepted 2 and refused 10. Separate Rust tests cover stronger refusal rules, including lease expiry and attempts to send a second turn. No provider credentials or real inference were used.
