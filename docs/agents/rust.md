# Rust policy

The desktop and internal libraries use Rust 1.99.1, edition 2024, std and Tokio. The workspace forbids first-party unsafe code. Use typed boundary errors and validated domain transitions. Do blocking Git, SQLite and filesystem work off the UI executor. Reserve an effect durably before invoking its owner. Reconcile uncertain outcomes without automatic resubmission.

Use the pinned toolchain and committed lockfile. Run `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo test --workspace --doc --locked`, `cargo nextest run --workspace --locked`, `cargo build --workspace --release --locked`, `cargo deny check` and `cargo doc --workspace --no-deps`. No first-party web target or mutually exclusive public features. Test native targets separately. Use llvm-cov to inspect missing paths. No crate is marked for registry publication.

Read the parity matrix and legacy specification for behavior. Keep the source implementation for each unverified unit, never call it from desktop. Run tests only on synthetic data in disposable roots. Do not copy ignored material. Use explicit staging.
