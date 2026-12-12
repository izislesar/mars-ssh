# egui-winit 0.33.3 — Linux terminal shortcut patch

Vendored from the crates.io package `egui-winit-0.33.3.crate`, SHA-256
`ec6687e5bb551702f4ad10ac428bab12acf9d53047ebb1082d4a0ed8c6251a29`.
The archive records [upstream commit 44cdd65](https://github.com/emilk/egui/tree/44cdd653e2317d300fb8a6c9c36b03f23991e803/crates/egui-winit).
The MIT and Apache 2.0 license texts are from that commit's repository root.
This copy includes the normalized Cargo manifest, README, and source files.
The application lockfile is authoritative.

Only `src/lib.rs` differs from the published Rust source. On Linux, while a
marked terminal widget actually has keyboard focus, Ctrl+C/V/X report their
original keydown modifiers. Only Ctrl+Shift+V reads the clipboard, attaching
the standard paste event immediately after the key. Ordinary text fields and
other platforms keep upstream behavior. No clipboard access backend changed.

Before upgrading, check upstream shortcut dispatch; preserve the key+paste
ordering or replace this patch with an equivalent upstream API. Run the
terminal and clipboard tests and verify `cargo tree -i egui-winit` resolves
the same package under both eframe and Mars SSH.
