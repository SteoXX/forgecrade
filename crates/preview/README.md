# Offline plan preview

The `forgecrade-preview` crate builds the M17 planner context from an authorized Git commit and records the peer response in the existing SQLite v2 format. The file peer is a deterministic offline boundary. Paths, source bytes, sealed suite digests, and check arguments stay outside the planner context. Confirming a preview records an acknowledgement of its exact digest. The execution journal requires a separately recorded grant before accepting attempts.

## Commands

Build with `cargo build -p forgecrade-preview --locked`. The workspace's Rust toolchain is sufficient to compile the CLI. Git is required for operations that inspect a repository. Use a disposable root with a direct child containing a SHA-1 repository, at least one local commit, and no remotes. Keep the state directory outside that root.

```sh
forgecrade-preview plan-preview-context PROJECTS brief.json manifest.json
forgecrade-preview plan-preview STATE PROJECTS brief.json manifest.json reply.json
forgecrade-preview plan-preview-read STATE RUN REVISION
forgecrade-preview plan-preview-status STATE RUN REVISION
forgecrade-preview plan-preview-events STATE RUN AFTER_SEQUENCE
forgecrade-preview plan-preview-confirm STATE PROJECTS RUN REVISION PLAN_DIGEST
```

All commands write one JSON result. Exit code 2 reports a refusal. Exit code 75 reports SQLite writer contention. The events command uses a run-wide cursor with at most 100 results per page. An unfinished intent is observable after restart, and replay leaves that peer call pending.

The schema retains the legacy application ID, user version, triggers, canonical event encoding and sequence constraints. No SQLite migration is applied to an existing v2 journal. Legacy v1 and altered schemas are refused. Pass a private state directory you control. On Windows, junctions and other reparse points are refused at the state boundary and hard-link count is checked through a native file handle. Linux tests cover the corresponding Unix path and link checks. Native Windows and macOS need separate validation.

## Verification

`cargo test -p forgecrade-preview --locked` exercises the reference digests, real temporary Git repositories, file authorization, concurrent reservation, peer deadline, crash after an intent commits, exact plan confirmation, sequence corruption and execution state replay. The crash test invokes its marked helper in a child process.

For the differential test, compile the unchanged TypeScript baseline in its own disposable checkout. Set `FORGECRADE_LEGACY_CLI` to that checkout's `apps/local/dist/cli.js`. Set `FORGECRADE_LEGACY_NODE` only if you need to select a specific Node binary.

```sh
cargo test -p forgecrade-preview --locked --test preview \
  compares_with_legacy_cli_in_both_directions -- --ignored --exact
```

On Linux the synthetic comparison covered 12 equivalent observations, with zero differences. It included Rust reads and acknowledgements of a legacy SQLite journal, legacy replay after a Rust write, byte-identical persisted responses, ordered receipts, refusals and base drift. Node is used solely to run that historical implementation for comparison.
