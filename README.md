# okkama-mysql

A MySQL (and MariaDB) driver for [Okkama](https://github.com/Okkama-lang/okkama). It is a Blade
package: Okkama modules in `src/` speak Okkama's portable `db` roles, and a native extension
(C ABI 1, built with the Okkama Rust SDK) wraps the Rust client
[mysql_async](https://crates.io/crates/mysql_async).

Code written against `DbConnection`, `DbPool`, `Query`, `Transaction` and `PreparedStatement`
runs on it unchanged. MySQL-specific extras include insert ids, column details, cancellation
counters and timeouts.

Status: 0.1.0, work in progress on branch `work/mysql-package`. CI:
[Actions](https://github.com/Okkama-lang/okkama-mysql/actions/workflows/ci.yml). Read
[What CI can and cannot check](#what-ci-can-and-cannot-check) first. Building the native library
needs the unpublished Rust SDK: CI packs it from a pinned candidate commit, and without one
those jobs fail with `BLOCKED`.

## Requirements and compatibility

| Component | Version | Notes |
|---|---|---|
| Okkama / Blade | 0.7.3 (release archives; 0.7.2 also verified) | Native extensions need ABI 1, which loads on Unix only. macOS arm64 and Linux x86_64 are fully verified; Linux x86_64 natively in CI with a packed SDK candidate (see [docs/verification.md](docs/verification.md)). |
| Native ABI | 1 (`OKKAMA_EXT_ABI`) | Matched exactly by the host. |
| Okkama Rust SDK | `okkama-ext` 0.1.0, revisions d208221d1, candidate 43e69a8955ce and 183536218 (#1238); CI pins `c3d053465` (the SDK under MIT OR Apache-2.0, on `release/074`), not public yet | **Not published** yet (no crates.io release). Packed locally from an Okkama source tree; see [Installation](#installation). |
| Rust | 1.97 or newer, edition 2024 | Blade runs `cargo build --release --locked`. |
| MySQL server | 8.4 LTS (tested 8.4.13) | `caching_sha2_password` and `mysql_native_password`. |
| MariaDB server | 11.4 (tested 11.4.14) | The same test suites pass. |
| Client | mysql_async 0.37.1, rustls 0.23 with ring | No OpenSSL. TLS 1.2 and 1.3. |

## Installation

The SDK is not on crates.io yet. The package's `native/Cargo.toml` asks for it as it will be
published (`okkama-ext = "0.1.0"`) and ships no SDK code. Until it is published, the SDK crates
are packed locally with `cargo package`, the way they would be published, and the *application*
replaces crates.io with a local directory that holds them (Cargo source replacement; no
`[patch]`, `path` or `git` anywhere). Steps from a clean checkout:

1. Install Okkama 0.7.3 from the [release page](https://github.com/Okkama-lang/okkama/releases/tag/v0.7.3).
   Check the `.sha256`, then run `./install.sh --prefix DIR` and put `DIR/bin` on `PATH`.
2. Pack the SDK: in a git checkout of `Okkama-lang/okkama` with the SDK revision at `HEAD`
   (shallow and sparse is enough: `okkama-rs/` and `tools/sdk/`), run this package's
   `scripts/sdk-candidate.sh /PATH/TO/okkama /PATH/TO/sdk`. It packs `okkama-ext-abi`,
   `okkama-ext-macros` and `okkama-ext` with the packaging stage of Okkama's own
   `tools/sdk/check.py`, so the `.crate` files are the ones a release would publish, and prints
   their sha256 (extra `NAME-VERSION.crate=SHA256` arguments must match). It writes
   `/PATH/TO/sdk/crates`, a directory with the packed SDK and every crates.io package of
   `native/Cargo.lock` (checked against the lock's checksums), and `/PATH/TO/sdk/config.toml`.
3. In your project, depend on this package with a pinned version, allow its native code, and
   point Cargo at the packed SDK:

   ```toml
   # blade.toml
   [dependencies]
   mysql = { path = "../okkama-mysql", version = "0.1.0" }   # or a git URL once tagged

   [native]
   allow = ["mysql"]
   ```

   Copy `/PATH/TO/sdk/config.toml` to `.cargo/config.toml` in the project root (keep it out of
   version control). It reads:

   ```toml
   [source.crates-io]
   replace-with = "okkama-sdk-candidate"

   [source.okkama-sdk-candidate]
   directory = "/PATH/TO/sdk/crates"
   ```

4. `blade sync` copies the package into `pkg/mysql`, records it in `blade.lock` and runs no
   Cargo. `blade build` builds the library into `target/native/mysql` (about 40 s the first
   time) and the program. `blade run` passes the library to `okkama exec --ext`.

`scripts/consumer-smoke.sh` does all of this in a fresh directory, from `git archive HEAD`.

## Quickstart

This program uses TLS with certificate verification, a parameterized query and a transaction.
It reads `MYSQL_HOST`, `MYSQL_PORT`, `MYSQL_USER`, `MYSQL_PASSWORD` and `MYSQL_CA` (a PEM file of
trusted roots). `scripts/readme-examples.sh` extracts it from this README. CI compiles it in an independent
Blade project, and `scripts/consumer-smoke.sh` builds and runs it against the test server, but
only where the SDK is available (see below). It prints `Ada has a balance` and `total 350.5001`.

<!-- example: quickstart -->
```okkama
module app;

import "pkg/mysql/src/mysql" take MysqlDatabase, MysqlCredentials, MysqlTls, MysqlOptions,
    MysqlDecimalText;
import "db/value" take DbInteger, DbDecimal;
import "db/error" take DbFailure;
import "db/transaction" take TransactionOptions;
import "crypto/secret" take SecretBytes;
import "math/decimal" take Decimal;
import "os/environment" take Environment;
import "io/stdout" take Stdout;

async main() is int {
    let env = Environment();
    // TLS that verifies the server's chain against MYSQL_CA and its host name.
    let database = MysqlDatabase(
        host: env.maybe("MYSQL_HOST").text() else "127.0.0.1",
        port: env.maybe("MYSQL_PORT").int() else 3306,
        credentials: MysqlCredentials(
            user: env.text("MYSQL_USER"),
            password: SecretBytes(env.text("MYSQL_PASSWORD"))
        ),
        tls: MysqlTls(authority: env.text("MYSQL_CA")),
        options: MysqlOptions("okkama_test")
    );
    let db = await database.connection();
    defer db.close();

    // A parameterized query: values are bound, never pasted into SQL.
    let ada = await db.query("SELECT name, balance FROM people WHERE id = ?", DbInteger(1)).one();
    Stdout().writeln(ada.text("name") + " has a balance");

    // A transaction: both updates or neither.
    let transfer = await db.transaction(TransactionOptions());
    try {
        let amount = DbDecimal(Decimal("0.5"));
        await transfer.execution(
            "UPDATE people SET balance = balance - ? WHERE id = ?",
            amount,
            DbInteger(1)
        );
        await transfer.execution(
            "UPDATE people SET balance = balance + ? WHERE id = ?",
            amount,
            DbInteger(2)
        );
        await transfer.commit();
    }
    catch failure is DbFailure {
        await transfer.rollback();
        throw;
    }
    let total = await db.query("SELECT SUM(balance) AS total FROM people").one();
    Stdout().writeln("total " + MysqlDecimalText(total.decimal("total")).string());
    0;
}
```

Pooling, prepared statements and a deadline (prints `Grace`, then `timed out`):

<!-- example: pool -->
```okkama
module app;

import "pkg/mysql/src/mysql" take MysqlDatabase, MysqlCredentials, MysqlTls, MysqlOptions,
    MysqlAcquiring, MysqlHealth;
import "db/pool" take DbPreparedPool, PoolOptions;
import "db/statement" take Execution;
import "db/value" take DbInteger;
import "crypto/secret" take SecretBytes;
import "async/timeout" take Within, TimedOut;
import "time/clock" take SystemClock;
import "time/duration" take Duration;
import "os/environment" take Environment;
import "io/stdout" take Stdout;

async main() is int {
    let env = Environment();
    let database = MysqlDatabase(
        host: env.maybe("MYSQL_HOST").text() else "127.0.0.1",
        port: env.maybe("MYSQL_PORT").int() else 3306,
        credentials: MysqlCredentials(
            user: env.text("MYSQL_USER"),
            password: SecretBytes(env.text("MYSQL_PASSWORD"))
        ),
        tls: MysqlTls(authority: env.text("MYSQL_CA")),
        options: MysqlOptions("okkama_test")
    );
    // Okkama's pool owns the connections; the driver keeps no pool of its own.
    let pool = DbPreparedPool(
        origin: MysqlAcquiring(database),
        options: PoolOptions(
            minimum: 0,
            maximum: 8,
            idle_timeout: Duration(seconds: (5 * 60).rat()),
            lifetime: Duration(seconds: (30 * 60).rat()),
            acquisition_timeout: Duration(seconds: 5.rat())
        ),
        clock: SystemClock(),
        health: MysqlHealth()
    );
    defer pool.close();
    let db = await pool.connection();
    defer db.close();

    // A prepared statement, run with its own values.
    let lookup = await db.prepared("SELECT name FROM people WHERE id = ?");
    let rows = await lookup.rows(DbInteger(2));
    Stdout().writeln((await rows.row()).text("name"));
    rows.close();

    // A deadline: the caller is released, and KILL QUERY stops the statement.
    let slow is Within<Execution> = Within(
        origin: db.execution("SELECT SLEEP(5)"),
        limit: Duration(seconds: 1 / 2),
        clock: SystemClock()
    );
    let outcome = try {
        await slow.outcome();
        "finished";
    }
    catch failure is TimedOut {
        "timed out";
    };
    Stdout().writeln(outcome);
    0;
}
```

## API

| Object | Does | What it is |
|---|---|---|
| `MysqlDatabase(host, port, credentials, tls, options)` | | A server. `connection()` opens a `MysqlConnection`. |
| `MysqlCredentials(user)`, `(user, password is SecretBytes)` | | Who connects. |
| `MysqlTls()`, `(authority)`, `(mode, authority)`, `(mode, authority, certificate, key)` | | `MysqlTlsMode.verify_identity` (default: chain and host name), `verify_ca` (chain only) or `disabled`. `authority` is a PEM file of trusted roots; `""` means the bundled Mozilla roots. A client certificate and key are optional. |
| `MysqlOptions(database)`, `(database, connect_timeout, statement_timeout, interrupt_grace, close_timeout, batch, statement_cache)` | | The defaults are 10 s, no statement limit, 2 s, 2 s, 256 rows and 64 statements. |
| `MysqlConnection` | `DbConnection`, `DbExecuting`, `DbPreparing`, `DbPreparedOpening`, `Closing` | Adds `outcome()` (affected rows, `inserted_id()`, warnings), `reader()`, `begun()`, `statement()`, `alive()`, `server_version()`, `thread_id()`, `interrupts()` and `in_transaction()`. |
| `MysqlTransaction` | `Transaction`, `DbExecuting`, `DbPreparing` | Becomes `TransactionEnded` after commit or rollback. One left open is rolled back before the connection's next operation. |
| `MysqlPrepared` | `PreparedStatement` | A server-side statement (`COM_STMT_PREPARE`). Adds `parameters()` and `outcome()`. |
| `MysqlRows` | `RowReading`, `Closing` | Streams rows in batches. `details()` gives `MysqlColumn`s. |
| `MysqlConnector` | `DbConnecting` | For `DbPool`. |
| `MysqlAcquiring` | `DbAcquiring` | For `DbPreparedPool`, with preparation and preparing transactions. |
| `MysqlHealth` | `DbChecking` | A pool health check (`DO 1`). |
| `MysqlDecimalText(decimal)` | | A decimal in plain notation (`350.5001`, never `3.505001e2`). |

Placeholders are `?`. A statement *with* values is prepared once per connection (LRU of
`statement_cache`) and runs through the binary protocol, so values never become SQL text. With
`statement_cache: 0` it is prepared for each use and closed after it ran. A
statement *without* values runs through the text protocol, which accepts any statement; `?` is
not a placeholder there.

## Types

| MySQL | Read as | Bound from |
|---|---|---|
| `TINYINT` … `BIGINT`, signed and unsigned, `BOOL` | `DbInteger`, exact up to `BIGINT UNSIGNED` 18446744073709551615 | `DbInteger` (exact; beyond 64 bits sent as decimal text), `DbBoolean` (1/0) |
| `BIT(n)` | `DbInteger` (the bits as an unsigned number) | `DbInteger` |
| `YEAR` | `DbInteger` | `DbInteger` |
| `DECIMAL(p,s)` | `DbDecimal`, exact (tested with `DECIMAL(65,30)`) | `DbDecimal` (plain decimal text, converted exactly by the server) |
| `FLOAT`, `DOUBLE` | `DbFloating` (`FLOAT` gives the same shortest decimal through both protocols) | `DbFloating` (binary64) |
| `CHAR`, `VARCHAR`, `TEXT`, `ENUM`, `SET`, `JSON` | `DbText` | `DbText` |
| `BINARY`, `VARBINARY`, `BLOB`, `GEOMETRY`, `VECTOR` | `DbBytes` | `DbBytes` |
| `DATE`, `TIME`, `DATETIME`, `TIMESTAMP` | `DbText` in MySQL's format, with the column's fractional digits: `2024-02-29`, `-838:59:59.000000`, `9999-12-31 23:59:59.999999` | `DbText` in the same format |
| `NULL` (any column) | `DbNull`. `Row.maybe(name)` gives none. | `DbNull()`, or any `DbX(Maybe.none)` |

`Column.declaration()` is the SQL type, for example `bigint unsigned`, `decimal(20,4)` or `varchar`.
`MysqlRows.details()` adds the original name, table and schema, the protocol type code, flags,
collation, decimals and length. Std's `Row.int(name)` reads a 64-bit signed `int`. Use
`Row.integer(name)` for `BIGINT UNSIGNED` values above 2^63 − 1.

## Errors

Every failure is std's `DbFailure.detailed(kind, operation, code, message)`:

- `code` is the server's SQLSTATE (`23000`, `42000`, `42S02`, …) or a driver code: `MYSQL_TLS_CERTIFICATE`,
  `MYSQL_TLS_REFUSED`, `MYSQL_TLS`, `MYSQL_IO`, `MYSQL_CLOSED`, `MYSQL_LOST`, `MYSQL_TIMEOUT`, `MYSQL_CANCELLED`,
  `MYSQL_COMMIT_UNKNOWN`, `MYSQL_PARAMETER_COUNT`, `MYSQL_VALUE`, `MYSQL_DEFERRABLE`, `MYSQL_AUTH_PLUGIN` and others.
- `kind` is the portable class. Constraint errors are 1062, 1451 and the other `23xxx` codes;
  syntax errors are 1064, 1146 and 1054; permission errors are 1044, 1045, 1142 and 1792.
  Deadlock is 1213, busy is 1205 (lock wait timeout), cancelled is 1317, timeout is 3024 or a
  client deadline, and resource is 1040 and 1203.
- `message` is written by the driver and names the MySQL error number
  (`MySQL rejected the operation (error 1062: duplicate key)`). The server's own text is never
  forwarded, because MySQL quotes values in it.

A closed connection, statement or reader throws `DbClosed`, and a busy connection throws `DbBusy`.
`COMMIT` throws `IndeterminateCommit` when its outcome is not known: the connection broke, or
a timeout, cancellation or `close()` interrupted it and it did not answer within
`interrupt_grace` (the connection is then dropped, so the server rolls back what is still
open). Do not simply retry after it. `deferrable` throws `DbFailure` (unsupported).

## Cancellation, timeouts and close

There are two separate things here, and the package provides both:

- **Local cancellation.** The Okkama task stops waiting. Each operation runs on the native side.
  Okkama waits for it in 50 ms slices, so a cancelled task, a `Within`/`Before` deadline or a
  scope exit releases the caller within about one slice. The tests measure the time from the
  call to the release: about 350 ms for a 300 ms deadline.
- **Server-side cancellation.** The statement stops executing. On cancellation, on
  `statement_timeout` or on `close()`, the driver sends `KILL QUERY <connection id>` on a
  short-lived second connection, with the same credentials and TLS. It then keeps reading the
  answer for `interrupt_grace`. When the statement stops in time, the connection stays usable.
  When it does not, or the side connection cannot be opened, the connection is dropped. The
  tests read `information_schema.PROCESSLIST` to check that the statement is gone, within
  about 60 ms.

A statement the server completed is reported as completed, even when `statement_timeout` or
`close()` sent `KILL QUERY` first: its effects are applied. For example, a killed bare
`SELECT SLEEP(10)` returns 1 without an error in MySQL, so it succeeds; a statement that reads a
table fails with 1317 when killed and is reported as `MYSQL_TIMEOUT` or `MYSQL_CANCELLED`. An
interrupted `COMMIT` or `ROLLBACK` without an answer leaves the transaction's state unknown, so
the connection is dropped.

A `row()` cancelled while it fetches (a `Within` or `Before` limit, a task cancel) closes its
`MysqlRows`: the fetch may already have taken the next batch, which the cancellation discards.
The next `row()` throws `DbClosed` instead of going on after the missing rows. Open a new reader
to read again.

A row reader closed early drops the rest of the answer in the background. After 200 ms of
draining, it sends `KILL QUERY` the same way. `close()` interrupts running work, sends QUIT and
is bounded by `interrupt_grace + close_timeout`; `settled()` waits for it. A connection that
was never closed is closed when it is destroyed.

## Pooling

Okkama's `DbPool` and `DbPreparedPool` are the only pool owners. The driver hands them single
connections (`MysqlConnector`, `MysqlAcquiring`), and mysql_async's own pool is unused. The
std pool does overload handling (`acquisition_timeout`), replacement of broken connections,
idle and lifetime limits, and health checks (`MysqlHealth`). A pooled lease is a portable
`DbConnection`, so MySQL-only methods are out of reach there: for the insert id, run
`SELECT LAST_INSERT_ID()` on the same lease.

## Correspondence with Okkama's PostgreSQL driver (std 0.7.2)

| PostgreSQL in std (`db/postgres`) | This package | Difference and why |
|---|---|---|
| `PostgresDatabase(transport, credentials, options, entropy)`; `(url)`, `(url, password)` | `MysqlDatabase(host, port, credentials, tls, options)` | No URL form yet. TCP only (no Unix socket). No entropy argument: the client does its own randomness for authentication. |
| `PostgresCredentials(user[, password])` | `MysqlCredentials(user[, password])` | Same shape. The password must be UTF-8. |
| `PostgresOptions(database, application, md5, cleartext, batch)` | `MysqlOptions(database, connect_timeout, statement_timeout, interrupt_grace, close_timeout, batch, statement_cache)` | MySQL negotiates its own plugins (caching_sha2, native). Cleartext passwords are always refused. Timeouts live here because the driver enforces them. |
| `PostgresTcp`, `PostgresTls(endpoint, CertificateIdentity, TlsClientPolicy)` | `MysqlTls(mode, authority, certificate, key)` | TLS runs inside the native library (rustls), not through Okkama's `net/tls`, so it takes a PEM file or the bundled Mozilla roots instead of `SystemTrustStore`. It adds `verify_ca` and client certificates. There is no silent plaintext fallback in either driver. |
| `PostgresConnector` (`DbConnecting`), `PostgresAcquiring` (`DbAcquiring`) | `MysqlConnector`, `MysqlAcquiring` | Same. `DbAcquisition` carries connection, preparation and transactions. |
| `PostgresConnection` (`DbConnection`, `DbExecuting`, `DbPreparing`, `DbPreparedOpening`, `Closing`) | `MysqlConnection` (same roles) | Plus `outcome`, `reader`, `begun`, `statement`, `alive`, `thread_id`, `interrupts`, `in_transaction`. |
| `PgTransaction` | `MysqlTransaction` | MySQL has no `DEFERRABLE`: refused as unsupported. Isolation goes through `SET TRANSACTION` before `START TRANSACTION READ ONLY/WRITE`. |
| `PgPrepared` | `MysqlPrepared` | Server-side statement with binary parameters. |
| `PgRows` | `MysqlRows` | Batches of `batch` rows from a background reader, with TCP backpressure. |
| `$1 … $n` placeholders, untyped text parameters | `?` placeholders, typed binary parameters | MySQL's own syntax. Values are typed by the client, so no `::int8` casts are needed. |
| Results in text format, decoded by type OID | Text and binary protocol, decoded by column type | Both protocols give the same cells (tested). Temporal values are `DbText` in both drivers. |
| `Column.declaration()` = `int4`, `text`, `oid:<n>` | `bigint unsigned`, `decimal(20,4)`, `varchar` | MySQL type names. `details()` gives the rest. |
| SQLSTATE in `code`, `PG_*` driver codes | SQLSTATE in `code`, `MYSQL_*` driver codes | MySQL reuses SQLSTATEs widely (`42000`, `HY000`), so the kind is chosen by error number first and SQLSTATE class second. |
| `CancelRequest` on a second connection when a reader closes early | `KILL QUERY` on a second connection on cancellation, statement timeout, close and early reader close | MySQL's equivalent. |
| No driver statement timeout | `statement_timeout` (client deadline and `KILL QUERY`) | `max_execution_time` would cover only `SELECT`. |
| Insert ids through `RETURNING` | `MysqlOutcome.inserted_id()` (from the OK packet) | MySQL has no `RETURNING` (MariaDB does). |
| No health check object | `MysqlHealth` (`DbChecking`) | For `DbPool(..., health)`. |
| Pure Okkama over `net/tcp` | Native extension over mysql_async with its own 2-thread Tokio runtime | Allowed by the brief: a thin adapter over an existing client, not a new protocol implementation. |

## Limitations

- **SDK not published.** Building needs a locally packed SDK and source replacement (see
  [Installation](#installation)); hosted CI packs a pinned candidate commit (below). The
  package's `Cargo.lock` records the SDK crates as crates.io packages without a checksum, so
  any packed SDK 0.1.0 fits. When the SDK is published, the source replacement goes away and
  the lock gets the published checksums (`cargo update -p okkama-ext -p okkama-ext-abi -p
  okkama-ext-macros`).
- **No prebuilt libraries.** ABI 1 has no binary distribution, so every application builds the
  library with Rust.
- **Temporal values are text.** There is no conversion to Okkama time types and no time zone
  handling: `TIMESTAMP` shows in the session time zone.
- **One result set.** For `CALL` with several result sets, the first is read and the rest are
  dropped. There are no multi-statement strings, no `LOAD DATA LOCAL INFILE`, no compression,
  no Unix sockets and no named pipes.
- **Bytes travel as strings.** In a non-binary context (`SELECT ?`), bytes bound with
  `DbBytes` come back as a text column, and invalid UTF-8 there is `MYSQL_VALUE`. Use binary
  columns or `CAST(? AS BINARY)`.
- **Cancellation is cooperative.** It takes at most one 50 ms slice locally, and a long
  statement costs about 20 small native calls a second. Server-side stopping is best effort,
  bounded by `interrupt_grace`, after which the connection is dropped. The SDK revision this
  package builds on does not expose the host's cancellation flag; a later SDK revision does
  (#1257), which would remove the slices.
- **Row reading.** While a `MysqlRows` is open, its connection is `DbBusy`. `Row.int` stops at
  64 bits (see [Types](#types)).
- **macOS release builds** keep line tables (`debug = "line-tables-only"`), because the Xcode 27
  linker writes a dylib that dyld refuses when the library has no debug info. Line tables avoid
  it.
- **Unix only**, as ABI 1.

## Tests

| What | Command | Needs |
|---|---|---|
| Test server (MySQL 8.4 or MariaDB 11.4, TLS, test data) | `scripts/mysql-up.sh` (`MYSQL_IMAGE=mariadb:11.4 MYSQL_PORT=33062 MYSQL_CONTAINER=okkama-mariadb-test` for MariaDB); `scripts/mysql-down.sh [--remove]` | Docker |
| Rust unit tests | `cargo test --locked --manifest-path core/Cargo.toml --lib` | Rust |
| Rust integration tests: TLS, all types through both protocols, parameters, transactions, errors, timeout, cancellation with a server-side check, bounded close, cursors, prepared statements, concurrency | `cargo test --locked --manifest-path core/Cargo.toml --test live` (with `MYSQL_TEST_REQUIRED=1`, a missing server fails) | the test server |
| Okkama module tests | `okkama run -t src/mysql.ok` | Okkama 0.7.3 |
| Okkama end-to-end through the native library: 15 checks, including the std pool (overload and recovery) and concurrent tasks | `cargo --config /PATH/TO/sdk/config.toml build --release --locked --manifest-path native/Cargo.toml`, then `okkama run --ext native/target/release/libokkama_mysql.{dylib,so} tests/live.ok` | packed SDK (`scripts/sdk-candidate.sh`), the test server |
| Independent Blade project (`blade sync/build/run`) running the README examples | `scripts/readme-examples.sh` and then `scripts/consumer-smoke.sh .test/readme/quickstart.ok tests/readme/quickstart.out` | packed SDK (`OKKAMA_SDK_CANDIDATE=/PATH/TO/sdk`), the test server |

The test settings are `MYSQL_TEST_HOST`, `MYSQL_TEST_PORT` (33061), `MYSQL_TEST_PASSWORD` and
`MYSQL_TEST_CERTS`. Their defaults are test-only placeholders for a throwaway container.

### What CI can and cannot check

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs on pull requests with
`contents: read` permissions:

- **okkama**: released Okkama 0.7.3 (sha256 pinned). It runs `okkama fmt --check`, `okkama lint`
  and `okkama check` on the modules, tests and README examples, plus the module tests.
- **core**: rustfmt, clippy `-D warnings`, `cargo build --locked`, unit tests, and integration
  tests against a real MySQL 8.4 server with TLS and test data. A missing server fails the job.
- **native-and-smoke** (ubuntu-24.04 x86_64, no emulation): builds the native library with
  `blade build` in an independent Blade project made from the README examples, runs them with
  `blade run`, compares the library's exports with `src/native.ok` and runs `tests/live.ok`
  against MySQL 8.4 with TLS. The SDK comes from a candidate commit of the Okkama repository,
  set together with the sha256 of its three crates: `OKKAMA_SDK_COMMIT` and `OKKAMA_SDK_SHA256` in
  the workflow, or both inputs `sdk_candidate` and `sdk_crate_sha256` of a manual run (a commit
  without the sha256 of all three crates, or sha256 without a commit, fails). The job
  sparse-checks out that commit, packs the SDK with `scripts/sdk-candidate.sh` through Okkama's
  `tools/sdk/check.py` packaging stage and requires each packed crate to have its sha256; then
  `scripts/sdk-licenses.sh` requires each unpacked SDK crate to hold LICENSE-MIT and LICENSE-APACHE
  byte for byte as that commit's `tools/sdk/licenses`, `license = "MIT OR Apache-2.0"` alone in its
  normalized `Cargo.toml`, no other licence or notice file and no GPL text. With no
  candidate and no SDK on crates.io, the job **fails on
  purpose with `BLOCKED`**, so the end-to-end tests and the Blade build and run never show as
  green without having run.

Pinned versions: Okkama 0.7.3 (archive sha256), Rust 1.97, `mysql:8.4.13` by digest, the SDK
candidate by commit and the sha256 of its three crates (`c3d053465`, not public yet: until
Okkama-lang/okkama has it, the native job cannot fetch it).

## Layout

| Path | Contents |
|---|---|
| `src/mysql.ok` | The public Okkama module `mysql`. |
| `src/native.ok` | `mysql/native`: the native declarations (`okkama ext declare`, documented). |
| `native/` | The cdylib: SDK glue only (`native/src/lib.rs`). |
| `core/` | The adapter over mysql_async: sessions, operations, values, failures. It does not use the SDK. |
| `tests/` | `live.ok`, test SQL, expected README output. |
| `scripts/` | The test server, test certificates, the consumer smoke, README extraction, the SDK candidate packing and its licence check. |
| `docs/design.md` | Client choice, threading and cancellation design. |
| `docs/verification.md` | What was run where, with results. |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this package by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

The native library is built from `native/` and `core/` together with the Rust crates pinned in
`native/Cargo.lock` and the Okkama Rust SDK. Those keep their own licenses, and whoever
distributes a built library has to follow them too. The SDK crates (`okkama-ext`,
`okkama-ext-abi`, `okkama-ext-macros`) are MIT OR Apache-2.0 from the SDK revision this package
pins (Okkama `c3d053465`, #1238) on; SDK revisions before it, such as d208221d1 and 183536218,
were GPL-3.0-only.
