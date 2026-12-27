# Database encryption at rest (SQLCipher)

Issue: [#3789](https://github.com/fritzprix/libr-agent/issues/3789) · Spike: `spikes/sqlcipher-poc/REPORT.md` (#3784)

The app's SQLite database (`libragent_v2.db` and profile variants) is encrypted
at rest with **SQLCipher 4**, linked through
`libsqlite3-sys/bundled-sqlcipher-vendored-openssl`. The same static SQLCipher
build serves sqlx (pools), rusqlite (headless tools), and sqlite-vec, so every
connection that opens a file database receives `PRAGMA key` before any other
work. In-memory test databases are not keyed.

Implementation: `src-tauri/src/lifecycle/db_crypto.rs` (key resolution, legacy
migration, wrong-key mapping) and `src-tauri/src/lifecycle/database.rs`
(`connect_sqlite_database` — the single chokepoint for app pools).

## Key supply

A random 256-bit key, hex-encoded (64 characters), resolved in this order:

| Priority | Source                                                                                 | When                                                                               |
| -------- | -------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| 1        | `LIBRAGENT_DB_KEY` env var                                                             | Documented supply path for non-GUI runs and key recovery/rotation                  |
| 2        | OS keychain — service `com.libr-agent.db`, account = profile (`prod` / `dev` / `demo`) | Desktop runs; generated and stored on first use                                    |
| 3        | Keyfile `<data_dir>/.db-key` (mode 0600)                                               | Hosts without keychain storage (headless Linux without Secret Service, containers) |

For **CLI, TUI, E2E, bench, and CI** runs on hosts without keychain storage,
either provision `LIBRAGENT_DB_KEY` explicitly or rely on the keyfile fallback;
both are per-profile (the keyfile lives in `LIBRAGENT_DATA_DIR` / the profile
data dir). Key material is zeroized in memory when the key guard is dropped and
is never logged; `Debug` on the key type hides it.

A wrong or missing key **fails closed**: SQLCipher reports
`file is not a database`, which is mapped to a `DatabaseError::ConnectionFailed`
with an explicit recovery hint. There is no plaintext fallback.

## Legacy migration

On startup, if the database file starts with the plaintext `SQLite format 3`
header, it is migrated once, before any pool opens:

1. One dedicated connection exports schema and data into a sibling temp file
   (`<db>.sqlcipher-mig.tmp`) via `ATTACH ... KEY` + `sqlcipher_export`.
2. The copy is verified: `PRAGMA integrity_check`, per-table row counts, and
   virtual-table parity (sqlite-vec `vec0` tables included).
3. Stale WAL/SHM sidecars are removed and the encrypted copy is atomically
   renamed over the original.

Any failure leaves the plaintext original untouched for a clean retry. Because
the key pragma is applied per connection, `VACUUM INTO` backups (startup
migration backups, `BackupManager`, headless write-back snapshots) stay
encrypted with the same key automatically.

## Restoring backups

Backups are encrypted copies. Restoring one requires the same key that
encrypted it — the keychain entry / `LIBRAGENT_DB_KEY` / keyfile of the same
profile. Restoring into a different profile's data dir without carrying the key
over will fail closed with the wrong-key hint above.
