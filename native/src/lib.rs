//! `mysql/native`: the Okkama ABI-1 surface of okkama-mysql. Thin glue: every
//! operation is a core `Op` the VM waits for in bounded slices (`wait`), so a
//! cancelled Okkama task is released within one slice and the operation is
//! interrupted on the server. See ../docs/design.md.
use mysql_core::{Cell, Config, Execution, Isolation, Op, Param, Tls};
use okkama_ext::{BigInt, Failure, Shared, extension, native, state};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// An open connection.
#[state(shared)]
struct Session(Arc<mysql_core::Session>);

/// A running or finished operation.
#[state(shared)]
struct Pending(Work);

/// Streamed rows of one result.
#[state(shared)]
struct Cursor(Arc<mysql_core::Cursor>);

/// A prepared statement.
#[state(shared)]
struct Statement(Arc<mysql_core::Prepared>);

/// One fetched batch of rows, flattened row-major.
#[state]
struct Batch {
    rows: i64,
    kinds: Vec<i64>,
    slots: Vec<i64>,
    integers: Vec<BigInt>,
    floats: Vec<f64>,
    texts: Vec<String>,
    blobs: Vec<Vec<u8>>,
}

enum Work {
    Session(Op<Arc<mysql_core::Session>>),
    Execution(Op<Execution>),
    Cursor(Op<Arc<mysql_core::Cursor>>),
    Statement(Op<Arc<mysql_core::Prepared>>),
    Batch(Op<Vec<Vec<Cell>>>),
    Unit(Op<()>),
    Flag(Op<bool>),
}

impl Work {
    fn wait(&self, slice: Duration) -> bool {
        match self {
            Work::Session(op) => op.wait(slice),
            Work::Execution(op) => op.wait(slice),
            Work::Cursor(op) => op.wait(slice),
            Work::Statement(op) => op.wait(slice),
            Work::Batch(op) => op.wait(slice),
            Work::Unit(op) => op.wait(slice),
            Work::Flag(op) => op.wait(slice),
        }
    }

    fn failure(&self) -> Option<mysql_core::Failure> {
        match self {
            Work::Session(op) => op.failure(),
            Work::Execution(op) => op.failure(),
            Work::Cursor(op) => op.failure(),
            Work::Statement(op) => op.failure(),
            Work::Batch(op) => op.failure(),
            Work::Unit(op) => op.failure(),
            Work::Flag(op) => op.failure(),
        }
    }

    fn cancel(&self) {
        match self {
            Work::Session(op) => op.cancel(),
            Work::Execution(op) => op.cancel(),
            Work::Cursor(op) => op.cancel(),
            Work::Statement(op) => op.cancel(),
            Work::Batch(op) => op.cancel(),
            Work::Unit(op) => op.cancel(),
            Work::Flag(op) => op.cancel(),
        }
    }
}

fn pending(work: Work) -> Pending {
    Pending(work)
}

fn misuse(what: &str) -> Failure {
    Failure::new("misuse", format!("{what}: the operation has another result type or no result yet"))
}

fn taken<T>(result: Option<Result<T, mysql_core::Failure>>, what: &str) -> Result<T, Failure> {
    match result {
        Some(Ok(value)) => Ok(value),
        Some(Err(failure)) => Err(Failure::new(failure.code, failure.message)),
        None => Err(misuse(what)),
    }
}

// ---- settings and values --------------------------------------------------

fn setting<'a>(settings: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    settings.get(name).map(String::as_str).filter(|value| !value.is_empty())
}

fn millis(settings: &BTreeMap<String, String>, name: &str, default: u64) -> Result<Duration, Failure> {
    match setting(settings, name) {
        None => Ok(Duration::from_millis(default)),
        Some(text) => text
            .parse::<u64>()
            .map(Duration::from_millis)
            .map_err(|_| Failure::new("MYSQL_OPTIONS", format!("{name} must be a number of milliseconds"))),
    }
}

fn config(settings: &BTreeMap<String, String>, password: &[u8]) -> Result<Config, Failure> {
    let host = setting(settings, "host").ok_or_else(|| Failure::new("MYSQL_OPTIONS", "host is required"))?;
    let user = setting(settings, "user").ok_or_else(|| Failure::new("MYSQL_OPTIONS", "user is required"))?;
    let mut config = Config::new(host, user);
    if let Some(port) = setting(settings, "port") {
        config.port = port.parse().map_err(|_| Failure::new("MYSQL_OPTIONS", "port must be 1..65535"))?;
    }
    if !password.is_empty() {
        config.password = Some(
            String::from_utf8(password.to_vec())
                .map_err(|_| Failure::new("MYSQL_OPTIONS", "the password must be UTF-8"))?,
        );
    }
    config.database = setting(settings, "database").map(str::to_owned);
    config.tls = match setting(settings, "tls").unwrap_or("verify_identity") {
        "disabled" => Tls::Disabled,
        "verify_ca" => Tls::VerifyCa,
        "verify_identity" => Tls::VerifyIdentity,
        _ => return Err(Failure::new("MYSQL_OPTIONS", "tls must be disabled, verify_ca or verify_identity")),
    };
    config.ca_file = setting(settings, "ca_file").map(Into::into);
    config.client_identity = match (setting(settings, "client_certificate"), setting(settings, "client_key")) {
        (Some(chain), Some(key)) => Some((chain.into(), key.into())),
        (None, None) => None,
        _ => return Err(Failure::new("MYSQL_OPTIONS", "a client certificate needs its key and the other way round")),
    };
    config.connect_timeout = millis(settings, "connect_timeout_ms", 10_000)?;
    let statement = millis(settings, "statement_timeout_ms", 0)?;
    config.statement_timeout = (!statement.is_zero()).then_some(statement);
    config.interrupt_grace = millis(settings, "interrupt_grace_ms", 2_000)?;
    config.close_timeout = millis(settings, "close_timeout_ms", 2_000)?;
    if let Some(cache) = setting(settings, "statement_cache") {
        config.statement_cache =
            cache.parse().map_err(|_| Failure::new("MYSQL_OPTIONS", "statement_cache must be a count"))?;
    }
    Ok(config)
}

/// Parameters as parallel arrays of one length: kinds 0 NULL, 1 integer,
/// 2 float, 3 text, 4 bytes; each value sits at its index in its array.
fn params(
    kinds: Vec<i64>,
    integers: Vec<BigInt>,
    floats: Vec<f64>,
    texts: Vec<String>,
    blobs: Vec<Vec<u8>>,
) -> Result<Vec<Param>, Failure> {
    let count = kinds.len();
    if [integers.len(), floats.len(), texts.len(), blobs.len()].iter().any(|len| *len != count) {
        return Err(Failure::new("misuse", "parameter arrays differ in length"));
    }
    let mut integers = integers.into_iter();
    let mut floats = floats.into_iter();
    let mut texts = texts.into_iter();
    let mut blobs = blobs.into_iter();
    kinds
        .into_iter()
        .map(|kind| {
            let (integer, float, text, blob) =
                (integers.next().unwrap(), floats.next().unwrap(), texts.next().unwrap(), blobs.next().unwrap());
            Ok(match kind {
                0 => Param::Null,
                1 => match i128::try_from(integer.clone()) {
                    Ok(value) => Param::integer(value),
                    Err(_) => Param::Text(integer.to_string()),
                },
                2 => Param::Float(float),
                3 => Param::Text(text),
                4 => Param::Bytes(blob),
                _ => return Err(Failure::new("misuse", "unknown parameter kind")),
            })
        })
        .collect()
}

fn batch_of(rows: Vec<Vec<Cell>>) -> Batch {
    let mut batch = Batch {
        rows: rows.len() as i64,
        kinds: Vec::new(),
        slots: Vec::new(),
        integers: Vec::new(),
        floats: Vec::new(),
        texts: Vec::new(),
        blobs: Vec::new(),
    };
    for cell in rows.into_iter().flatten() {
        let (kind, slot) = match cell {
            Cell::Null => (0, 0),
            Cell::Integer(value) => {
                batch.integers.push(BigInt::from(value));
                (1, batch.integers.len() - 1)
            }
            Cell::Float(value) => {
                batch.floats.push(value);
                (2, batch.floats.len() - 1)
            }
            Cell::Decimal(text) => {
                batch.texts.push(text);
                (3, batch.texts.len() - 1)
            }
            Cell::Text(text) => {
                batch.texts.push(text);
                (4, batch.texts.len() - 1)
            }
            Cell::Bytes(bytes) => {
                batch.blobs.push(bytes);
                (5, batch.blobs.len() - 1)
            }
            Cell::Temporal(text) => {
                batch.texts.push(text);
                (6, batch.texts.len() - 1)
            }
        };
        batch.kinds.push(kind);
        batch.slots.push(slot as i64);
    }
    batch
}

fn isolation(code: i64) -> Result<Isolation, Failure> {
    Ok(match code {
        0 => Isolation::ServerDefault,
        1 => Isolation::ReadUncommitted,
        2 => Isolation::ReadCommitted,
        3 => Isolation::RepeatableRead,
        4 => Isolation::Serializable,
        _ => return Err(Failure::new("misuse", "unknown isolation level")),
    })
}

fn batch_size(size: i64) -> Result<usize, Failure> {
    usize::try_from(size)
        .ok()
        .filter(|size| (1..=65_536).contains(size))
        .ok_or_else(|| Failure::new("MYSQL_OPTIONS", "batch must be 1..65536 rows"))
}

// ---- operations -------------------------------------------------------------

#[native]
fn connect(settings: BTreeMap<String, String>, password: &[u8]) -> Result<Pending, Failure> {
    Ok(pending(Work::Session(mysql_core::Session::connect(config(&settings, password)?))))
}

/// Waits up to millis; true once the operation finished.
#[native(blocking)]
fn wait(operation: Shared<Pending>, millis: i64) -> bool {
    operation.0.wait(Duration::from_millis(millis.clamp(0, 10_000) as u64))
}

/// [] when it succeeded (or still runs), else [kind, operation, code, number, message].
#[native]
fn failure(operation: &Pending) -> Vec<String> {
    match operation.0.failure() {
        None => Vec::new(),
        Some(f) => vec![f.kind.name().into(), f.operation.name().into(), f.code, f.number.to_string(), f.message],
    }
}

#[native]
fn cancel(operation: &Pending) {
    operation.0.cancel();
}

#[native(release)]
fn release_pending(operation: Shared<Pending>) {
    drop(operation);
}

#[native]
fn take_session(operation: &Pending) -> Result<Session, Failure> {
    match &operation.0 {
        Work::Session(op) => taken(op.take(), "take_session").map(Session),
        _ => Err(misuse("take_session")),
    }
}

/// [affected rows, last insert id or -1, warnings].
#[native]
fn take_execution(operation: &Pending) -> Result<Vec<BigInt>, Failure> {
    match &operation.0 {
        Work::Execution(op) => taken(op.take(), "take_execution").map(|done| {
            vec![
                BigInt::from(done.affected),
                done.last_insert_id.map_or(BigInt::from(-1), BigInt::from),
                BigInt::from(done.warnings),
            ]
        }),
        _ => Err(misuse("take_execution")),
    }
}

#[native]
fn take_cursor(operation: &Pending) -> Result<Cursor, Failure> {
    match &operation.0 {
        Work::Cursor(op) => taken(op.take(), "take_cursor").map(Cursor),
        _ => Err(misuse("take_cursor")),
    }
}

#[native]
fn take_statement(operation: &Pending) -> Result<Statement, Failure> {
    match &operation.0 {
        Work::Statement(op) => taken(op.take(), "take_statement").map(Statement),
        _ => Err(misuse("take_statement")),
    }
}

#[native]
fn take_batch(operation: &Pending) -> Result<Batch, Failure> {
    match &operation.0 {
        Work::Batch(op) => taken(op.take(), "take_batch").map(batch_of),
        _ => Err(misuse("take_batch")),
    }
}

#[native]
fn take_flag(operation: &Pending) -> Result<bool, Failure> {
    match &operation.0 {
        Work::Flag(op) => taken(op.take(), "take_flag"),
        Work::Unit(op) => taken(op.take(), "take_flag").map(|()| true),
        _ => Err(misuse("take_flag")),
    }
}

// ---- sessions ---------------------------------------------------------------

#[native]
#[allow(clippy::too_many_arguments)]
fn run(
    session: &Session,
    sql: &str,
    kinds: Vec<i64>,
    integers: Vec<BigInt>,
    floats: Vec<f64>,
    texts: Vec<String>,
    blobs: Vec<Vec<u8>>,
) -> Result<Pending, Failure> {
    let values = params(kinds, integers, floats, texts, blobs)?;
    Ok(pending(Work::Execution(session.0.execute(sql.to_owned(), values))))
}

#[native]
#[allow(clippy::too_many_arguments)]
fn query(
    session: &Session,
    sql: &str,
    kinds: Vec<i64>,
    integers: Vec<BigInt>,
    floats: Vec<f64>,
    texts: Vec<String>,
    blobs: Vec<Vec<u8>>,
    batch: i64,
) -> Result<Pending, Failure> {
    let values = params(kinds, integers, floats, texts, blobs)?;
    Ok(pending(Work::Cursor(session.0.query(sql.to_owned(), values, batch_size(batch)?))))
}

#[native]
fn prepare(session: &Session, sql: &str) -> Pending {
    pending(Work::Statement(session.0.prepare(sql.to_owned())))
}

#[native]
fn begin(session: &Session, isolation_level: i64, read_only: bool) -> Result<Pending, Failure> {
    Ok(pending(Work::Unit(session.0.begin(isolation(isolation_level)?, read_only))))
}

#[native]
fn finish(session: &Session, commit: bool) -> Pending {
    pending(Work::Unit(session.0.finish(commit)))
}

#[native]
fn abandon(session: &Session) {
    session.0.abandon_transaction();
}

#[native]
fn ping(session: &Session) -> Pending {
    pending(Work::Unit(session.0.ping()))
}

#[native]
fn close(session: &Session) {
    session.0.close();
}

#[native]
fn settle(session: &Session) -> Pending {
    pending(Work::Flag(session.0.settled()))
}

#[native]
fn session_closed(session: &Session) -> bool {
    session.0.closed()
}

#[native]
fn session_thread(session: &Session) -> i64 {
    i64::from(session.0.thread_id())
}

#[native]
fn session_version(session: &Session) -> String {
    session.0.server_version().to_owned()
}

#[native]
fn session_interrupts(session: &Session) -> i64 {
    session.0.interrupts() as i64
}

#[native]
fn session_in_transaction(session: &Session) -> bool {
    session.0.in_transaction()
}

#[native(release)]
fn release_session(session: Shared<Session>) {
    drop(session);
}

// ---- prepared statements ----------------------------------------------------

#[native]
fn statement_execute(
    statement: &Statement,
    kinds: Vec<i64>,
    integers: Vec<BigInt>,
    floats: Vec<f64>,
    texts: Vec<String>,
    blobs: Vec<Vec<u8>>,
) -> Result<Pending, Failure> {
    let values = params(kinds, integers, floats, texts, blobs)?;
    Ok(pending(Work::Execution(statement.0.execute(values))))
}

#[native]
#[allow(clippy::too_many_arguments)]
fn statement_query(
    statement: &Statement,
    kinds: Vec<i64>,
    integers: Vec<BigInt>,
    floats: Vec<f64>,
    texts: Vec<String>,
    blobs: Vec<Vec<u8>>,
    batch: i64,
) -> Result<Pending, Failure> {
    let values = params(kinds, integers, floats, texts, blobs)?;
    Ok(pending(Work::Cursor(statement.0.query(values, batch_size(batch)?))))
}

#[native]
fn statement_parameters(statement: &Statement) -> i64 {
    i64::from(statement.0.parameters())
}

#[native]
fn statement_closed(statement: &Statement) -> bool {
    statement.0.closed()
}

#[native]
fn statement_close(statement: &Statement) {
    statement.0.close();
}

#[native(release)]
fn release_statement(statement: Shared<Statement>) {
    drop(statement);
}

// ---- cursors and batches ----------------------------------------------------

#[native]
fn fetch(cursor: &Cursor) -> Pending {
    pending(Work::Batch(cursor.0.fetch()))
}

#[native]
fn cursor_close(cursor: &Cursor) {
    cursor.0.close();
}

#[native]
fn cursor_closed(cursor: &Cursor) -> bool {
    cursor.0.closed()
}

#[native]
fn cursor_ended(cursor: &Cursor) -> bool {
    cursor.0.ended()
}

/// Per column: name, declaration, original name, table, original table, schema.
#[native]
fn cursor_texts(cursor: &Cursor) -> Vec<String> {
    cursor
        .0
        .columns()
        .iter()
        .flat_map(|c| {
            [
                c.name.clone(),
                c.declaration.clone(),
                c.original_name.clone(),
                c.table.clone(),
                c.original_table.clone(),
                c.schema.clone(),
            ]
        })
        .collect()
}

/// Per column: protocol type, flags, collation id, decimals, length.
#[native]
fn cursor_numbers(cursor: &Cursor) -> Vec<i64> {
    cursor
        .0
        .columns()
        .iter()
        .flat_map(|c| {
            [
                i64::from(c.type_code),
                i64::from(c.flags),
                i64::from(c.charset),
                i64::from(c.decimals),
                i64::from(c.length),
            ]
        })
        .collect()
}

#[native(release)]
fn release_cursor(cursor: Shared<Cursor>) {
    drop(cursor);
}

#[native]
fn batch_rows(batch: &Batch) -> i64 {
    batch.rows
}

#[native]
fn batch_kinds(batch: &Batch) -> Vec<i64> {
    batch.kinds.clone()
}

#[native]
fn batch_slots(batch: &Batch) -> Vec<i64> {
    batch.slots.clone()
}

#[native]
fn batch_integers(batch: &Batch) -> Vec<BigInt> {
    batch.integers.clone()
}

#[native]
fn batch_floats(batch: &Batch) -> Vec<f64> {
    batch.floats.clone()
}

#[native]
fn batch_texts(batch: &Batch) -> Vec<String> {
    batch.texts.clone()
}

#[native]
fn batch_blobs(batch: &Batch) -> Vec<Vec<u8>> {
    batch.blobs.clone()
}

#[native(release)]
fn release_batch(batch: &Batch) {
    let _ = batch;
}

extension!(
    "mysql/native",
    [
        connect, wait, failure, cancel, release_pending, take_session, take_execution, take_cursor, take_statement,
        take_batch, take_flag, run, query, prepare, begin, finish, abandon, ping, close, settle, session_closed,
        session_thread, session_version, session_interrupts, session_in_transaction, release_session,
        statement_execute, statement_query, statement_parameters, statement_closed, statement_close,
        release_statement, fetch, cursor_close, cursor_closed, cursor_ended, cursor_texts, cursor_numbers,
        release_cursor, batch_rows, batch_kinds, batch_slots, batch_integers, batch_floats, batch_texts, batch_blobs,
        release_batch
    ],
    states: [Session, Pending, Cursor, Statement, Batch]
);
