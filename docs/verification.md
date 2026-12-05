# Verification record

Results of the checks run on 2026-12-03 and 2026-12-04 for 0.1.0 on `work/mysql-package`, with
released Okkama/Blade 0.7.2. The release archives were downloaded, checked against their
`.sha256` and installed with `install.sh --prefix` into a private prefix. Hosted CI is described
in the README under "What CI can and cannot check".

## Servers

The servers are throwaway Docker containers started by `scripts/mysql-up.sh`, with TLS
certificates from `scripts/test-certs.sh` (a private CA plus an unrelated CA for negative
tests) and data from `tests/sql/init.sql`. The accounts are `okkama`, `okkama_tls` (REQUIRE
SSL) and `okkama_ro` (SELECT only).

| Server | Version |
|---|---|
| MySQL | 8.4.13 (`mysql:8.4`) |
| MariaDB | 11.4.14 (`mariadb:11.4`) |

## macOS arm64 (host)

| Check | MySQL 8.4 | MariaDB 11.4 |
|---|---|---|
| core unit tests (`cargo test --lib`) | pass | (no server needed) |
| core integration tests (`core/tests/live.rs`, 12 tests) | 12/12 | 12/12 |
| Okkama module tests (`okkama run -t src/mysql.ok`) | pass | (no server needed) |
| Okkama end-to-end through the native library (`tests/live.ok`, 14 checks), also under `OKKAMA_EXT_CHECK=1` and repeated 3 times | 14/14 | 14/14 |
| Independent Blade project from `git archive HEAD`, pinned path dependency, `blade sync` / `blade build` / `blade run`, both README examples, output compared, `blade run --no-native` refuses | pass | not run |

## Linux x86_64 (Docker `linux/amd64` under emulation on the same host)

The library was cross-built in a native arm64 `rust:1.97-bookworm` container
(`--target x86_64-unknown-linux-gnu`, `cargo build --release --locked`, cross gcc). It is an
ELF x86-64 shared object. The released Linux Okkama 0.7.2 ran it in a `linux/amd64` container
that shares the MySQL container's network, so TLS to 127.0.0.1 is verified against the
certificate.

| Check | Result |
|---|---|
| `okkama ext declare` of the `.so` | matches `src/native.ok` |
| `tests/live.ok` through the native library, MySQL 8.4 | 14/14 |
| `okkama run -t src/mysql.ok` | pass |
| Independent Blade project: `blade sync` and `okkama check` of the README quickstart | pass |
| `blade build` / `blade run` on Linux | **not done**: rustc segfaults under qemu emulation, so Blade cannot run Cargo there. Done natively on an x86_64 runner on 2026-12-05 (next section, issue #4). |

The Rust core's unit and integration tests also run natively on x86_64 in hosted CI
(ubuntu-24.04, MySQL 8.4 with TLS).

## Linux x86_64, native (GitHub runner ubuntu-24.04, 2026-12-05)

CI run [47413935473](https://github.com/Okkama-lang/okkama-mysql/actions/runs/47413935473), commit dfca369 of this branch, started by hand with the input
`sdk_candidate=43e69a8955ce936d7cc3be1a42c219b984836cef` (Okkama `feature/1238-sdk-074`, based on
v0.7.3). The runner is x86_64 (`uname -m` checked by the job), no emulation and no cross build.

| Pinned | Value |
|---|---|
| Okkama / Blade | 0.7.3, `okkama-0.7.3-linux-x86_64.tar.gz` sha256 e93a96fc… (pinned and checked) |
| Rust | 1.97.1, host `x86_64-unknown-linux-gnu` |
| MySQL | `mysql:8.4.13@sha256:dda33f32…` (amd64 image), server reports 8.4.13 |
| SDK | sparse checkout of the public Okkama at 43e69a8955ce, `cargo package` of the three crates with verification; `.crate` sha256 `okkama-ext` c82312cd…, `okkama-ext-abi` 07149d77…, `okkama-ext-macros` ecec4ad4… (the same on macOS arm64) |

| Check | Result |
|---|---|
| Directory source: 142 crates.io packages checked against the lock, 3 packed; source replacement in the project's `.cargo/config.toml`, `native/Cargo.toml` unchanged | pass |
| Independent Blade project from `git archive HEAD`: `blade sync`, `okkama check`, `blade build` (`cargo build --release --locked`), `blade run` of both README examples, output compared, `blade run --no-native` refuses | pass |
| The library Blade built | ELF 64-bit x86-64 shared object; `okkama ext declare` matches `src/native.ok` |
| `tests/live.ok` through that library against MySQL 8.4 with TLS | 15/15 |
| Rust core: rustfmt, clippy, unit and integration tests against MySQL 8.4; Okkama modules with 0.7.3 | pass (same run) |

Pushes without a candidate still fail the native job with `BLOCKED`, as designed.

### Host 0.7.4 candidate 54f9821b4, Packages 47511766886, macOS arm64 (2026-12-05)

A local repeat of the host-dependent checks on the 0.7.4 candidate host. Linux x86_64 on that host
follows once the tagged Packages build is published; this run is macOS arm64 only.

| | |
|---|---|
| Host | Okkama `release/074` 54f9821b4fe67c15a02775acc302229247e8301a, artifacts of [Packages 47511766886](https://github.com/Okkama-lang/okkama/actions/runs/47511766886) (no release): `okkama-0.7.4-nightly.20261205.54f9821-macos-aarch64.tar.gz`, sha256 `c6bab5edc851b2859235b7d002e90646a72e4ada61544f7b63e15cc06ea0621e` (checked against its `.sha256`), installed with `install.sh --prefix` into a private prefix; `okkama --version` prints `okkama 0.7.4`, `blade --version` `0.7.4` |
| SDK | not repacked: the directory source of the CANDIDATE run below (commit 183536218c49), sha256 checked again: abi `514da5d2…3554`, macros `50951a79…4699`, ext `be7ae499…9211` |
| Rust | 1.97.1 (8bab26f4f 2026-07-14), aarch64-apple-darwin |
| MySQL | `mysql:8.4.13@sha256:dda33f32f0a2dce4cdbf3ffc3ea4db2a99d8f3fa4f22ad41986995f5b9fa46e5` (arm64), server 8.4.13, TLS |

| Check | Normal | `OKKAMA_EXT_CHECK=1` |
|---|---|---|
| `okkama fmt --check`, `okkama lint` (6 accessor notes, as with 0.7.3; no warnings), `okkama check` of the modules and tests | pass | |
| Module tests (`okkama run -t src/mysql.ok`) | pass | pass |
| Independent Blade project of both README examples under `env -i` with empty HOME and CARGO_HOME: `blade sync`, `blade build` (`cargo build --release --locked`), `blade run`, output compared (the pool example's `Within` prints `timed out`), `blade run --no-native` refuses | pass (nothing downloaded) | pass |
| `okkama ext declare` of the library Blade built | matches `src/native.ok` | |
| `tests/live.ok` against MySQL 8.4, three runs each | 15/15, 15/15, 15/15 | 15/15, 15/15, 15/15 |

The checks #1335 (`Within`/`Before`) touches, from those runs:

| Check in `tests/live.ok` | Normal (3 runs) | `OKKAMA_EXT_CHECK=1` (3 runs) |
|---|---|---|
| `Within` 300 ms over `SELECT SLEEP(20)`: `TimedOut`, caller released; `KILL QUERY` stops the statement; connection reusable, one interrupt | released in 342 / 328 / 337 ms, server stopped within 60 / 59 / 57 ms | 338 / 335 / 326 ms, 58 / 58 / 58 ms |
| `Within` 300 ms over a slow `row()`: `TimedOut`, reader closed, next `row()` is `DbClosed`, connection reusable | pass | pass |
| `statement_timeout` 300 ms: `MYSQL_TIMEOUT`, connection reusable | pass | pass |
| Close during a running statement: interrupted, `settled()` | settled in 206 / 206 / 209 ms, `DbClosed` after | 205 / 208 / 205 ms |
| Pool overload, killed connection replaced; four concurrent `SLEEP(0.5)` | pass, 510–513 ms | pass, 509–526 ms |

"Server stopped within" counts from the caller's release to the first process-list query that no
longer shows the statement, polled every 50 ms. On this host it is one poll (about 58 ms); host
0.7.3 with the same library on the same machine gave 61 / 2 / 56 ms, so this is the local Docker
timing and not a change of 0.7.4 (on the x86_64 runner it was 1–2 ms).

### CANDIDATE run: SDK archives with LICENSE (2026-12-05)

A candidate run: it does not change acceptance, and the final SDK is checked again before the
release.

CI run [47501208803](https://github.com/Okkama-lang/okkama-mysql/actions/runs/47501208803), commit
0865f1c of this branch (package content as at 5b6c9e4), inputs
`sdk_candidate=183536218c4974dbe638a881cd6d367ef29e029f` (Okkama `release/074`; every `.crate`
carries the repository's LICENSE since 9b0bcf240) and `sdk_crate_sha256` with the values below.
All four jobs green.

| | |
|---|---|
| SDK commit | `183536218c4974dbe638a881cd6d367ef29e029f`, packed by `package()` of its `tools/sdk/check.py`: file lists as `tools/sdk/package-files.txt`, `legal: LICENSE in every package, byte for byte as the repository's` |
| `okkama-ext-abi-0.1.0.crate` | sha256 `514da5d29c86586aa61706bfe736e4fcc135dc39fb5e3d5f6d82501f8a8e3554` (as expected) |
| `okkama-ext-macros-0.1.0.crate` | sha256 `50951a7998385bfa24c90fdb6b473339191c8af81a6381095d5aa902a7404699` (as expected) |
| `okkama-ext-0.1.0.crate` | sha256 `be7ae499fa33d0f86a050ad5617bd84e6b1868ef93a1817e1c9d1b85d4a39211` (as expected) |
| Host | public Okkama/Blade 0.7.3 (ABI 1), `okkama-0.7.3-linux-x86_64.tar.gz` sha256 `e93a96fcbafbd64d27b8c395f6ef08b4f6982c7e247bde56ff6e24586627b612` |
| Rust | 1.97.1 (8bab26f4f 2026-07-14), host `x86_64-unknown-linux-gnu` |
| MySQL | `mysql:8.4.13@sha256:dda33f32f0a2dce4cdbf3ffc3ea4db2a99d8f3fa4f22ad41986995f5b9fa46e5`, amd64 image `sha256:33f341bb4280a492e81e481adfb539cfaf0f47e3874bdf8f28f3fcb8fc13fd9a`, server 8.4.13, TLS |
| Runner | GitHub ubuntu-24.04, x86_64 (checked), no emulation |

| Check (Linux x86_64) | Result |
|---|---|
| LICENSE in the unpacked SDK crates of the directory source the consumer's Cargo reads (`okkama-ext-abi`, `okkama-ext-macros`, `okkama-ext` 0.1.0), compared with `LICENSE` at the commit (sha256 `3972dc97…`) and listed in each `.cargo-checksum.json` | present, equal |
| Independent Blade project of both README examples under `env -i` with empty HOME and CARGO_HOME (only the released Okkama, the toolchain's bin directory and system tools on PATH): `blade sync`, `blade build` (`cargo build --release --locked`), `blade run`, output compared, `--no-native` refuses | pass; nothing downloaded into CARGO_HOME |
| Library: ELF 64-bit x86-64, `okkama ext declare` matches `src/native.ok` | pass |
| `tests/live.ok` against MySQL 8.4 | 15/15 |
| `tests/live.ok` with `OKKAMA_EXT_CHECK=1` | 15/15 |
| Rust core (fmt, clippy, unit, integration against MySQL 8.4); Okkama modules with 0.7.3 | pass |

The same packaging, the `env -i` Blade smoke of both examples and `tests/live.ok` (15/15, with
and without `OKKAMA_EXT_CHECK=1`) also passed on macOS arm64 with Okkama 0.7.3 against
`mysql:8.4.13`, with the same three sha256.

Before the release this is repeated only if the SDK archives change (another commit or other
sha256) or the host is not the public 0.7.3: the workflow by hand with `sdk_candidate` and
`sdk_crate_sha256` set to the final values.

### Repeat on the 0.7.4 SDK candidate, canonical packaging (2026-12-05)

CI run [47442311475](https://github.com/Okkama-lang/okkama-mysql/actions/runs/47442311475), commit
79abc73 of this branch, inputs `sdk_candidate=26001a65b8249bee5e1c9d9c9fdc0e45c3b507b6` (HEAD of
Okkama `release/074`) and `sdk_crate_sha256` with the values below. No change to the package was
needed for this SDK.

The crates are packed by the packaging stage of Okkama's `tools/sdk/check.py` at that commit (git
archive of `okkama-rs`, `publish = false` replaced by `publish = true`, file lists checked against
`tools/sdk/package-files.txt`, `cargo package` of the three with verification), so they are the
bytes a release publishes. The job compares their sha256 with the expected values and fails on a
difference.

| | |
|---|---|
| Host | Okkama/Blade 0.7.3, `okkama-0.7.3-linux-x86_64.tar.gz` sha256 `e93a96fcbafbd64d27b8c395f6ef08b4f6982c7e247bde56ff6e24586627b612` |
| Rust | 1.97.1 (8bab26f4f 2026-07-14), host `x86_64-unknown-linux-gnu` |
| MySQL | `mysql:8.4.13@sha256:dda33f32f0a2dce4cdbf3ffc3ea4db2a99d8f3fa4f22ad41986995f5b9fa46e5`, amd64 image `sha256:33f341bb4280a492e81e481adfb539cfaf0f47e3874bdf8f28f3fcb8fc13fd9a`, server 8.4.13 |
| `okkama-ext-abi-0.1.0.crate` | sha256 `a5fb8bc8f2e295e4bb9d3f6795da7155efbf4d2ed528c8ee33ecd0e2b0fd3695` (as check.py) |
| `okkama-ext-macros-0.1.0.crate` | sha256 `e65445c9c1783f88dd60447ab2a0a6ded6cd943ba7e922a129d6b41ec8262970` (as check.py) |
| `okkama-ext-0.1.0.crate` | sha256 `9e49cb9811a5aaa7b0c90f9327e1a89a329f5f5eee8a140f9456833c62abdd5e` (as check.py) |

Both README examples through `blade sync` / `blade build` / `blade run` with the expected output,
the library's exports match `src/native.ok`, `tests/live.ok` 15/15. The same sha256 came out on
macOS arm64.

An earlier run on the same commit ([47441319951](https://github.com/Okkama-lang/okkama-mysql/actions/runs/47441319951),
also green) packed with this package's own method: `publish = false` deleted in a workspace of
the three crates only. Its crates differ from the canonical ones by the `publish = true` line in
the normalized `Cargo.toml` and `Cargo.toml.orig`, and `okkama-ext`'s packaged `Cargo.lock`
carries the siblings' checksums, so all three sha256 differed (`9f15f238…`, `255a7b27…`,
`6e5abe95…`). Those values are not the release's.

To repeat on the final SDK: run the workflow by hand with `sdk_candidate` set to the final commit
and `sdk_crate_sha256` set to what `tools/sdk/check.py` prints for it.

## SDK packed locally (2026-12-05, mechanics only)

`scripts/sdk-candidate.sh` was run on the SDK crates of Okkama d208221d1 (`git archive` of
`okkama-rs/Cargo.toml` and the three `okkama-ext*` crates, the same paths the CI job checks out
sparsely). These runs check the packing and the source replacement, not Linux x86_64 (issue #4
stays open until the native CI job passes on an x86_64 runner).

| Check | macOS arm64 (host) | Linux arm64 (Docker `rust:1.97-bookworm`, native) |
|---|---|---|
| `cargo package` of the three crates, sha256 of the `.crate` files | `okkama-ext` 908dcc60…, `okkama-ext-abi` eca69733…, `okkama-ext-macros` 22eb9a03… | identical |
| Directory source: 142 crates.io packages checked against the lock, 3 packed | pass | pass |
| `cargo build --release --locked --offline` of `native/` against it (lock unchanged) | pass | pass |
| Independent Blade project with Okkama 0.7.2, `blade sync` / `blade build` / `blade run` of both README examples (`mysql:8.4.13` by digest), output compared, `--no-native` refuses | pass | not run |
| `tests/live.ok` through the library Blade built | 15/15 | not run |
| `okkama ext declare` of that library | matches `src/native.ok` (formatted, without comments) | not run |
| Without a packed SDK, `consumer-smoke.sh` stops with `BLOCKED` (exit 3) | pass | not run |
| The same Blade smoke (both examples) and `tests/live.ok` with released Okkama 0.7.3; module fmt/lint/check/tests with 0.7.3 | pass, 15/15 | not run |

Okkama keeps the SDK crates `publish = false` until it decides to publish them. With that flag
Cargo does not verify a set of unpublished crates against each other (it looks for the siblings
on crates.io), so the script drops the flag in its temporary copy of the crates, and
`cargo package` verifies each crate against the packed siblings. The sha256 values above are
from an earlier version of the script that packed without verification.

## What the checks cover

- **TLS**:
  - Verified handshake by IP address and by host name, with `Ssl_version` read back.
  - An unrelated CA is refused (`MYSQL_TLS_CERTIFICATE`).
  - The bundled roots refuse the private CA.
  - A REQUIRE SSL account is refused over plain TCP (1045).
- **Types**:
  - Every column of `kinds` decodes identically through the text and binary protocols:
    integers including `BIGINT UNSIGNED` max and `BIGINT` min, `DECIMAL(65,30)`, `FLOAT`,
    `DOUBLE`, `BIT`, `YEAR`, UTF-8 text, `BINARY`, `VARBINARY`, `BLOB`, `ENUM`, `SET`, `JSON`,
    `DATE`, `TIME` (negative, fractional), `DATETIME(6)`, `TIMESTAMP(3)`, and an all-NULL row.
  - Parameters round-trip: unsigned 64-bit, integers beyond 64 bits, decimals, floats,
    bytes, booleans, NULL, and text that looks like SQL.
- **Writes**: affected rows, `LAST_INSERT_ID`, and warnings.
- **Transactions**:
  - Commit, and rollback with every isolation level used.
  - A read-only transaction refuses writes (1792).
  - A transaction dropped without commit is rolled back before the next statement.
  - `TransactionEnded` after the end.
- **Errors**:
  - SQLSTATE and kind for duplicate key (23000), syntax (42000), unknown table (42S02),
    permission (42000/1142) and wrong password (28000/1045).
  - Parameter-count errors leave the connection usable.
  - The server text is not forwarded.
  - Plus `NoRows`, `TooManyRows`, `QueryLimitExceeded` and `RowsEnded`.
- **Pool** (std `DbPreparedPool` over `MysqlAcquiring`, and `DbPool` over `MysqlConnector`):
  - A third lease beyond `maximum: 2` fails after the 0.5 s acquisition timeout.
  - A connection killed with `KILL CONNECTION` is replaced, and the pool works again,
    including prepared statements through a lease.
- **Concurrency**: four Okkama tasks on four connections, `SLEEP(0.5)` each, finish in about
  0.52 s.
- **Cancellation**:
  - A 300 ms `Within` around `SLEEP(20)` releases the caller in about 340 ms.
  - The statement leaves `information_schema.PROCESSLIST` within about 60 ms (MySQL) or
    5 ms (MariaDB).
  - The interrupt counter shows one `KILL QUERY`, and the connection is reused afterwards.
  - Dropping an operation cancels it too (core).
- **Statement timeout**: `MYSQL_TIMEOUT` after 300 ms, and the connection is reused.
- **Close**: a running `SLEEP(30)` is interrupted, `settled()` returns in about 210 ms, and
  later work throws `DbClosed`.
- **Busy**: an open row reader makes the connection `DbBusy`. An early close of a
  100 000-row result recovers the connection in well under the bound.
