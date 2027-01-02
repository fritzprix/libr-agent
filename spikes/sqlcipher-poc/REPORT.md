# SQLCipher Go/No-Go report — issue #3784

**Decision: GO** — encrypt `libragent_v2.db` at rest with SQLCipher on the existing
`sea-orm 1.1` + `sqlx-sqlite` + `sqlite-vec` stack, subject to the conditions in
[Conditions for #3789](#conditions-for-3789).

Evidence: the standalone PoC in this directory (`cargo run --release`) passes all
7 checks on Linux. Production `Cargo.toml` is untouched — the spike is a standalone
crate outside the `src-tauri` workspace.

## Environment

| Component | Version |
| --- | --- |
| Host | Linux x86_64 (this development machine) |
| Rust | cargo 1.100.1 (3acc79c0c 2026-11-05) |
| SQLCipher | 4.5.7 community (`PRAGMA cipher_version`), bundled via `libsqlite3-sys 0.30.1` `bundled-sqlcipher-vendored-openssl` |
| SQLite | 3.45.3 (SQLCipher build) |
| sqlx / sqlx-sqlite | 0.8.6 (same as `sea-orm 1.1` resolves in production) |
| rusqlite | 0.32.1 (`bundled-sqlcipher`, unified onto the same libsqlite3-sys) |
| sqlite-vec | 0.1.9 |
| openssl (vendored) | openssl-src 4.1.0 via openssl-sys 0.9.119 |

Dependency resolution (`cargo tree -d`): the only duplicate packages are
`crypto-common`/`digest`/`sha2` feature variants inside sqlx (pure Rust, harmless).
**There is exactly one `libsqlite3-sys 0.30.1`** serving sqlx-sqlite, rusqlite and
sqlite-vec — one SQLCipher static build, no duplicate native SQLite symbols, and
`sqlite3_auto_extension` registers against the same `sqlite3` sqlx opens.

## PoC results

`cargo run --release` (release build), raw output:

```text
PASS cipher_build — sqlite 3.45.3, cipher_version Some("4.5.7 community")
PASS pooled_pragma_key — header encrypted on disk=true, rows after reopen with key=8, wrong-key rejected=true (rejected at connect: error returned from database: (code: 26) file is not a database)
PASS sqlite_vec — knn on encrypted db: first-pass ids=[3, 1], reopen-with-key ok=true
PASS rusqlite_plaintext — plaintext header=true, rows=2, keyless read of plaintext=2, wrong-key rejected via rusqlite=true
PASS vacuum_into — VACUUM INTO from encrypted source: ok=true, copy header plaintext=false, readable without key=false, readable with same key=true
PASS sqlcipher_export — plaintext → ATTACH KEY → sqlcipher_export → encrypted target readable with key: true
PASS perf — kdf_iter=256000; unlock avg 69.496294ms (open→key→first read, 3 samples, target < 1s); 500 autocommit inserts enc 1.587141049s vs plain 1.510558275s (x1.05); 500 point reads enc 5.986504ms vs plain 5.842075ms (x1.02)

== summary: 7 checks, 0 failed ==
```

## Findings per investigation item

### 1. Driver & link path — no conflict

`libsqlite3-sys 0.30` with `bundled-sqlcipher-vendored-openssl` unifies with
rusqlite's `bundled-sqlcipher` (both enable `libsqlite3-sys/bundled-sqlcipher` on
the same 0.30 crate), so **one** SQLCipher static build serves sqlx and rusqlite.
`cargo tree -d` shows no duplicate native SQLite. The PoC binary links and runs
both stacks in one process (checks 2–4).

### 2. Per-connection keying — works, fails closed at connect

- sqlx-sqlite 0.8.6 pre-orders the `key` pragma first
  (`sqlx-sqlite-0.8.6/src/options/mod.rs:124-125`), so `PRAGMA key` runs before
  `journal_mode` and everything else on **every** pooled connection. Verified:
  pool writes through multiple connections, closes, reopens — data intact
  (8/8 rows), file header encrypted on disk.
- **Quoting gotcha:** `pragma_string()`
  (`sqlx-sqlite-0.8.6/src/options/connect.rs:66-76`) emits
  `PRAGMA key = <value>;` **without quoting the value**. A key containing `-`,
  spaces, or quotes breaks the SQL parser (`near "-": syntax error`). Keys must
  be passed pre-quoted (`'...'`) or be hex/base64-url safe characters.
- **Wrong key is rejected at connect time**, not at first query: sqlx applies
  `journal_mode` right after the key pragma, and that header read fails with
  code 26 (`file is not a database`). No plaintext fallback — fail closed.

### 3. sqlite-vec ABI compatibility — works

`vec0` virtual table creation, inserts and KNN queries pass against the
SQLCipher-built `libsqlite3-sys`, including after close/reopen with the key
(knn ids `[3, 1]`, nearest first). One ordering constraint: the auto-extension
must be registered **before** connections open (the pool pre-opens
`min_connections` eagerly). The production ordering in
`src-tauri/src/lifecycle/database.rs` (`register_sqlite_vec()` at startup,
before pool creation) is already correct.

### 4. Plaintext rusqlite compatibility — works

A SQLCipher-linked rusqlite reads and writes **plaintext** SQLite files
transparently (header stays `SQLite format 3\0`, keyless reads work), and
rejects a wrong key on encrypted files. The Settings Firefox `cookies.sqlite`
import (`rusqlite`, unencrypted third-party files) keeps working unchanged.

### 5. Encrypted backup & legacy migration — both paths verified

- **`VACUUM INTO` from an encrypted source writes an ENCRYPTED copy under the
  same key** (copy header is not plaintext, not readable keyless, readable with
  the key). This contradicts the old SQLCipher-3-era "VACUUM INTO writes
  plaintext" lore: `src-tauri/src/lifecycle/database_backup.rs:66-71` needs
  **no change** — backups stay encrypted and WAL-consistent as today.
- **Legacy plaintext → encrypted migration** via a dedicated connection:
  `ATTACH DATABASE '<enc>' AS enc KEY '<key>'` → `SELECT sqlcipher_export('enc')`
  → `DETACH` produces an encrypted target readable with the key (verified,
  2/2 rows). This is the migration primitive for #3789. Note ATTACH/export are
  per-connection — a pool round-robins them onto connections that never saw the
  ATTACH, so the migration must pin one connection.

### 6. Build & performance — acceptable (Linux)

- **Unlock (KDF) latency:** `kdf_iter=256000` (SQLCipher 4 default,
  PBKDF2-HMAC-SHA512). Measured open → `PRAGMA key` → first page read:
  **69.5 ms average** (3 samples) — 14× under the < 1 s target. The KDF is
  lazy: the pragma alone costs ~0.1 ms and the derivation lands on the first
  page read. Raising `kdf_iter` scales this linearly — re-measure before
  tuning.
- **IO overhead:** 500 autocommit inserts x1.05, 500 point reads x1.02 vs
  plaintext (fsync/page-cache dominated; per-page AES is negligible).
- **Cold build of the spike crate:** 126.5 s (2m 06s, this Linux host,
  `cargo clean` first; dominated by vendored OpenSSL + the SQLCipher
  amalgamation); warm rebuild ~2.3 s. The production app's cold build is
  unaffected (separate target dir, no shared dependencies added).
- **Production build impact: zero.** The spike lives outside the `src-tauri`
  workspace; production `Cargo.toml` and its dependency graph are unchanged.
- **Cross-platform:** Linux built and ran here. Windows/macOS compilation of
  the vendored-openssl SQLCipher amalgamation is **not yet CI-verified** —
  `build-check.yml` only covers `src-tauri` (`cd src-tauri && cargo check
  --all-targets`). Windows additionally needs Strawberry Perl + nasm for the
  vendored OpenSSL build. See follow-ups.

### 7. Key management recommendation

**Option A — OS-keychain auto-key (recommended).** Generate a random 256-bit
key, store it hex-encoded in the OS keychain through the existing `keyring`
stack (`src-tauri/src/mcp/keychain.rs` pattern; new service name, e.g.
`com.libr-agent.db`, keyed per profile). Zero UX friction at boot; blocks
passive file scans/indexers (the issue's stated goal); hex encoding sidesteps
the sqlx pragma-quoting gotcha. Risk: losing the keychain entry loses the data
— mitigate with a documented recovery path (the verified `sqlcipher_export`
to a key-protected backup, plus an optional keyfile export).

**Option B — per-launch passphrase.** Requires a 2-stage boot (unlock screen
before the DB opens), key injection for CLI/TUI/E2E (env var or keyfile), and
a REKEY story for passphrase changes. Keep the KDF settings consistent and
explicit (note: `src-tauri/src/commands/migration_commands/crypto.rs` uses
PBKDF2-SHA256 @ 100k for backup *files*; SQLCipher's DB KDF is
PBKDF2-HMAC-SHA512 @ 256k — do not conflate the two).

**Pick A** for the local single-user default (KISS, matches the app's threat
model: protect data at rest from other local users/processes). Offer B later
as an opt-in if the family/shared-PC guide (#3787) calls for it.

## Conditions for #3789

1. Store/pass the key as **hex** (or pre-quote it for `SqliteConnectOptions::pragma`).
2. Keep `register_sqlite_vec()` **before** pool creation (already the case).
3. Legacy migration: single dedicated connection, `ATTACH ... KEY` +
   `sqlcipher_export`, verify row counts, then atomic rename; keep the
   plaintext original until verified.
4. `database_backup.rs` `VACUUM INTO` needs **no change** (copy stays
   encrypted under the same key) — but the backup *file* encryption of #3790
   remains orthogonal and still applies.
5. Wrong-key connect errors must surface a clear "key does not match this
   profile/backup" message (route through the existing
   `DatabaseError::ConnectionFailed`).
6. Do not raise `kdf_iter` without re-measuring unlock latency.
7. Before merging #3789, verify the production build with SQLCipher on
   **Windows and macOS** (see follow-up issue).

## Residual risks & follow-ups

- **Windows/macOS spike build unverified** — `build-check.yml` does not cover
  the spike crate; follow-up filed as **#3799** (compile-verify
  `spikes/sqlcipher-poc` on all three OSes before #3789 merges).
- **sqlite-vec version coupling** — sqlite-vec 0.1.9 must keep resolving onto
  `libsqlite3-sys 0.30.x`; a future sqlite-vec bump could pull a different
  major of libsqlite3-sys and split the static build. Re-run this PoC on
  upgrades.
- **WAL side files** — `-wal`/`-shm` persist after `pool.close()` (observed);
  benign: `VACUUM INTO` is WAL-consistent and close-checkpoints on process
  exit.
- **Demo/E2E/bench overrides** — startup path overrides (`LIBRAGENT_DATA_DIR`,
  #3788/#3796) keep working; the key comes from the keychain, not the path.

## Fallback (if ever re-evaluated as No-Go)

Application-level encryption via `src-tauri/src/commands/migration_commands/crypto.rs`
(AES-256-GCM, PBKDF2-SHA256 @ 100k, `LIBRAGENT_ENC_V1` container): either
whole-file copy-in/copy-out or per-column encryption of sensitive fields. Cost:
loses transparent querying — FTS/BM25 and `vec0` would need a decrypted working
copy in memory or on disk, which erodes the at-rest guarantee. The PoC shows
this fallback is not needed.

## Reproduce

```bash
cd spikes/sqlcipher-poc
cargo run --release          # the 7-check harness, exit 0 = all pass
cargo run --release --bin debug -- /tmp/sqlcipher-debug   # bisect scenarios A–G
```

The `debug` binary records the diagnostic scenarios used during the spike
(A: rusqlite keyed flow, B: sqlx on a rusqlite-keyed file, D: exact production
option set, E: check-1-then-check-2 sequence, G: sqlx-created file reopened).