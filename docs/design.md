# Design

## Choosing the client

The brief asks for a thin Rust adapter over an existing MySQL client, not a new protocol
implementation. Candidates, compared on 2026-12-03 with `cargo info` and `cargo tree` (normal
dependencies, TLS through rustls with ring):

| | mysql_async 0.37.1 | sqlx-mysql 0.9.1 (sqlx) | mysql 28.0.4 |
|---|---|---|---|
| Model | async, Tokio | async, Tokio (or async-std) | blocking |
| Protocol core | mysql_common (shared with `mysql`) | its own | mysql_common |
| TLS | rustls (ring or aws-lc) or native-tls: custom roots, `skip_domain_validation`, client identity | rustls or native-tls | rustls or native-tls |
| Dynamic rows | `Row` → `Vec<Value>` (Int, UInt, Float, Double, Bytes, Date, Time) and full `Column` metadata (type, flags, collation, decimals, length, original names) | `MySqlRow` with typed decoding through `Decode`; it is built for compile-time types, and dynamic raw access and column metadata are thinner | as mysql_async |
| Prepared statements | explicit `prep`/`close`, optional LRU cache | cached by the executor | as mysql_async |
| Connection id for `KILL QUERY` | `Conn::id()` | not exposed as such (`SELECT CONNECTION_ID()` works) | exposed by the connection |
| Dropping an operation mid-flight | allowed: the future can be dropped, but the connection may not be reused | allowed, connection discarded | impossible, blocking call |
| Own pool | optional (`Pool`), not needed | central (`Pool`), connections usable alone | optional |
| License | MIT OR Apache-2.0 | MIT OR Apache-2.0 | MIT OR Apache-2.0 |
| Distinct crates (normal deps) | 140 | 131 | 121 |

**mysql_async** wins. The driver is generic: it reads columns of any type with full metadata,
and mysql_async's `Value`/`Column` model is exactly that, whereas sqlx is built around
compile-time typed decoding. Being async, it lets an operation run in the background and be
interrupted, which the cancellation design below needs; the blocking `mysql` crate would need
a thread per operation and could not drop one. It exposes the connection id for `KILL QUERY`.
Its pool and statement cache can both be switched off, so Okkama's `db/pool` stays the single
pool owner. Its license is permissive, and with rustls and ring it needs no OpenSSL. The extra
dependencies over sqlx (`regex`, `rust_decimal` via mysql_common) are a small cost.

## Layers

```
src/mysql.ok        Okkama: db roles, value capture, rows, failures (module mysql)
src/native.ok       Okkama: native declarations (module mysql/native)
native/src/lib.rs   SDK glue: states, ABI value mapping, nothing else
core/               mysql_async adapter: Session, Op, Cursor, Prepared, Cell, Failure
```

`core` does not depend on the SDK. It builds and tests on its own, with Rust unit tests and
integration tests against a real server. That is also what hosted CI can run while the SDK
is unpublished.

## Threads and waiting

docs/extensions.md asks for VM-thread callbacks under 1 ms, and in the SDK revision this
package builds on (d208221d1) `#[native(blocking)]` functions cannot see the host's
cancellation flag (a later revision adds `&Cancel`, #1257). The host also keeps
a cancelled language Future pending until the native job returns. A query running inside one
blocking call would therefore hold up every Okkama timeout and cancellation for as long as
the query runs (checked: a 3 s blocking call under a 100 ms `Within` times out after 3005 ms;
Okkama-lang/okkama#1257).

So every operation is a `core::Op`, a task on the adapter's own Tokio runtime (two worker
threads per process). Starting one is a sync native call that returns a `Pending` state at
once. Okkama then calls `native async wait(pending, 50)`, a blocking function that returns
after at most 50 ms, in a loop (`MysqlWork.done()` in src/mysql.ok). A cancelled Okkama task
is released after at most one slice. Its `catch Cancelled` calls `cancel(pending)`, and the
`MysqlWork` destroy block releases the state, and dropping an `Op` cancels it too.

Operations on one connection queue on a FIFO lock (`tokio::sync::Mutex`). A row reader's
background task holds the lock until its result is read through or dropped. Meanwhile, new
operations from the program are refused with `busy` (`DbBusy`) instead of waiting forever
behind a reader the same task holds.

## Interruption

`Session::interruptible` races the operation against its cancellation signal, the statement
deadline and the session's shutdown signal. When one of those wins:

1. It increments the interrupt counter and opens a side connection with the same options. On
   it, it sends `KILL QUERY <thread id>` and disconnects, bounded by `interrupt_grace`.
2. At the same time it keeps driving the original operation for `interrupt_grace`. A
   statement killed by the server ends with error 1317 or, for `SLEEP`, with a normal result,
   and the connection stays usable.
3. When the operation does not finish in time, the failure is marked `connection_lost` and
   the connection is dropped. The next operation gets `MYSQL_LOST`, and a pool replaces the
   connection.

The failure the caller sees has kind `cancelled`, `timeout` or, for close, `closed`. With
cancellation, the caller has usually gone already, so nobody reads the failure.

## Values

Statements with values use the binary protocol through a prepared statement, from a
per-connection LRU of `statement_cache` entries. mysql_async's own cache is off, because its
eviction would close statements the program holds. Statements without values use the text
protocol. `ColumnInfo::cell` decodes both protocols by column type into the same `Cell`, and
the live tests compare the two for every type. The parameter count is checked before sending,
because mysql_async leaves the connection unusable after its own mismatch error.

Across the ABI, parameters are parallel arrays (`kinds`, `integers` as arbitrary-precision
ints, `floats`, `texts`, `blobs`). A batch of rows is a state with flat arrays, read by
`MysqlBatch` into std `Row`s.
