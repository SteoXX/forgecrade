# Historical T3 Labs smoke input

`m0-fixture-workflow.ts` copies the original M0 fixture unchanged. Its SHA-256 is `3a15f23cdfdec8d9b5e005da548038c185306e193f0f2f2fe038c99eb82a2520`. It is test data for the external T3 Code runtime. Only T3 can evaluate its injected workflow DSL. The Rust application does not load it, and release packages exclude it.

The optional test copies it into an isolated state directory after confirming that Labs is off. The workflow records a checkpoint and asks a synthetic question. It has no provider steps, network operations or access to user files.
