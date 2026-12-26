# sqlcipher-poc — #3784 spike

Standalone proof-of-concept for the SQLCipher Go/No-Go evaluation (issue
#3784). It is deliberately **outside** the `src-tauri` cargo workspace (own
`[workspace]` table) so the production dependency graph stays untouched.

## Run

```bash
cargo run --release   # 7-check harness; exit 0 = all checks pass
```

| Check | Investigates |
| --- | --- |
| `cipher_build` | SQLCipher-linked build, cipher version (item 1) |
| `pooled_pragma_key` | `PRAGMA key` on every pooled sqlx connection; wrong-key rejection (item 2) |
| `sqlite_vec` | `vec0` virtual table + KNN on an encrypted DB (item 3) |
| `rusqlite_plaintext` | plaintext reads/writes through the SQLCipher build (item 4) |
| `vacuum_into` | `VACUUM INTO` behaviour on an encrypted source (item 5a) |
| `sqlcipher_export` | legacy plaintext → encrypted migration (item 5b) |
| `perf` | unlock (KDF) latency and IO overhead vs plaintext (item 6) |

`src/bin/debug.rs` holds the bisect scenarios (A–G) used while diagnosing the
sqlx pragma-quoting and wrong-key-connect findings.

**Results and the Go/No-Go decision: [REPORT.md](REPORT.md)** (mirrored to the
issue and to `.libragent/specs/multi-user-profiles/`).

Dependency note: `libsqlite3-sys 0.30` with `bundled-sqlcipher-vendored-openssl`
unifies with rusqlite's `bundled-sqlcipher` onto a single SQLCipher static
build — verify with `cargo tree -d` after any dependency bump (see REPORT.md,
"Residual risks").