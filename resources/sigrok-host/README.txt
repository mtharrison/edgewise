Edgewise Out-of-Process Sigrok Decoder Host
===========================================

`worker.py` is MIT-licensed clean-room code authored as part of Edgewise.
It runs in an isolated Python child process and communicates with Edgewise over
versioned NDJSON IPC (`v: 1`) on stdin/stdout.

Edgewise's Rust core (`crates/logic-core`) NEVER statically or dynamically links
`libsigrokdecode` or GPL protocol decoders. Third-party sigrok Python protocol
decoders (typically licensed under GPL-2.0-or-later / GPL-3.0-or-later) are
loaded solely inside this isolated subprocess from either:

  1. A user-configured sigrok decoder directory (via Analyzers -> More -> Folder…
     or the `EDGEWISE_SIGROK_DECODERS_DIR` environment variable),
  2. An existing local PulseView / Homebrew / system `libsigrokdecode/decoders`
     installation, or
  3. An optional aggregated `sigrok-decoders/` resource folder created by
     `scripts/fetch-sigrok-decoders.mjs` (which keeps the upstream GPL COPYING
     license, source tarball, and source pointers isolated alongside the files,
     matching Edgewise's `fx2lafw` aggregation pattern).
