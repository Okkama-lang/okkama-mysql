//! One MySQL connection and everything that runs on it.
//!
//! Operations on a session run one at a time (a FIFO lock around the
//! connection). Each one can be interrupted, by its caller's cancellation, by
//! the statement timeout or by close(): the adapter then sends KILL QUERY for
//! the connection's thread on a short-lived side connection and keeps reading
//! the answer for `interrupt_grace`; a statement that stops in time leaves the
//! connection usable, one that does not gets the connection dropped.
use crate::config::Config;
use crate::failure::{Failure, Kind, Operation};
use crate::op::{Op, OpSignal, Signal};
use crate::value::{Cell, ColumnInfo, Param};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Params, QueryResult, Statement, TextProtocol, Value};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OwnedMutexGuard, mpsc, watch};

const NO_TRANSACTION: u8 = 0;
const OPEN_TRANSACTION: u8 = 1;
const ABANDONED_TRANSACTION: u8 = 2;

static CURSOR_IDS: AtomicU64 = AtomicU64::new(1);

/// The connection and its statement cache, present until lost or closed.
#[derive(Debug)]
struct Link {
    conn: Conn,
    /// Statements prepared for parameterised one-off SQL, oldest first.
    cache: VecDeque<(String, Statement)>,
}

/// What a statement without a result set did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Execution {
    pub affected: u64,
    /// LAST_INSERT_ID of the statement, when it generated one.
    pub last_insert_id: Option<u64>,
    pub warnings: u16,
}

/// Isolation levels MySQL accepts in SET TRANSACTION.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    ServerDefault,
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl Isolation {
    fn sql(self) -> Option<&'static str> {
        match self {
            Isolation::ServerDefault => None,
            Isolation::ReadUncommitted => Some("READ UNCOMMITTED"),
            Isolation::ReadCommitted => Some("READ COMMITTED"),
            Isolation::RepeatableRead => Some("REPEATABLE READ"),
            Isolation::Serializable => Some("SERIALIZABLE"),
        }
    }
}

/// An open MySQL connection.
#[derive(Debug)]
pub struct Session {
    link: Arc<Mutex<Option<Link>>>,
    config: Arc<Config>,
    thread_id: u32,
    server_version: String,
    closed: AtomicBool,
    shutdown: Signal,
    /// The id of the cursor the program still holds open, 0 for none.
    cursor: AtomicU64,
    transaction: AtomicU8,
    interrupts: AtomicU64,
    closing: watch::Sender<bool>,
}

impl Session {
    /// Connects.
    pub fn connect(config: Config) -> Op<Arc<Session>> {
        let config = Arc::new(config);
        Op::spawn(move |signal| async move {
            let connecting = Conn::new(config.opts());
            let conn = tokio::select! {
                result = tokio::time::timeout(config.connect_timeout, connecting) => match result {
                    Ok(Ok(conn)) => conn,
                    Ok(Err(error)) => return Err(Failure::from_mysql(&error, Operation::Connecting)),
                    Err(_) => return Err(Failure::new(Kind::Timeout, Operation::Connecting, "MYSQL_TIMEOUT",
                        "connecting took longer than the connect timeout")),
                },
                _ = signal.wait() => return Err(Failure::new(Kind::Cancelled, Operation::Connecting,
                    "MYSQL_CANCELLED", "connecting was cancelled")),
            };
            let (major, minor, patch) = conn.server_version();
            let (closing, _) = watch::channel(false);
            Ok(Arc::new(Session {
                thread_id: conn.id(),
                server_version: format!("{major}.{minor}.{patch}"),
                link: Arc::new(Mutex::new(Some(Link { conn, cache: VecDeque::new() }))),
                config,
                closed: AtomicBool::new(false),
                shutdown: Signal::default(),
                cursor: AtomicU64::new(0),
                transaction: AtomicU8::new(NO_TRANSACTION),
                interrupts: AtomicU64::new(0),
                closing,
            }))
        })
    }

    /// The server's thread id for this connection (CONNECTION_ID()).
    pub fn thread_id(&self) -> u32 {
        self.thread_id
    }

    /// "major.minor.patch" from the handshake.
    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// How many times KILL QUERY was sent for this connection.
    pub fn interrupts(&self) -> u64 {
        self.interrupts.load(Ordering::SeqCst)
    }

    /// Whether an open transaction is tracked.
    pub fn in_transaction(&self) -> bool {
        self.transaction.load(Ordering::SeqCst) == OPEN_TRANSACTION
    }

    /// Refuses a new operation on a closed session or while a cursor is open.
    fn admit(&self) -> Result<(), Failure> {
        if self.closed() {
            return Err(Failure::new(Kind::Connection, Operation::Executing, "closed", "the connection was closed"));
        }
        if self.cursor.load(Ordering::SeqCst) != 0 {
            return Err(Failure::new(
                Kind::Busy,
                Operation::Executing,
                "busy",
                "a row reader is still open on this connection",
            ));
        }
        Ok(())
    }

    /// Runs a statement that returns no rows (rows it does return are read
    /// and dropped). Statements without parameters use the text protocol.
    pub fn execute(self: &Arc<Self>, sql: String, params: Vec<Param>) -> Op<Execution> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        let session = self.clone();
        let capacity = self.config.statement_cache;
        Op::spawn(move |signal| async move {
            let deadline = session.deadline();
            let mut guard = session.lock(&signal, Operation::Executing).await?;
            session
                .guarded(&mut guard, &signal, deadline, Operation::Executing, move |link: &mut Link| {
                    Box::pin(async move {
                        if params.is_empty() {
                            let result: QueryResult<'_, '_, TextProtocol> = link.conn.query_iter(sql).await?;
                            result.drop_result().await?;
                        } else {
                            let (statement, once) = cached(link, &sql, capacity).await?;
                            let ran = async {
                                arity(&statement, params.len())?;
                                let values: Vec<Value> = params.into_iter().map(Param::into_value).collect();
                                let result = link.conn.exec_iter(&statement, Params::Positional(values)).await?;
                                result.drop_result().await
                            }
                            .await;
                            if once && in_step(&ran) {
                                // The outcome is the statement's; a failed close shows on the next use.
                                let _ = link.conn.close(statement).await;
                            }
                            ran?;
                        }
                        Ok(Execution {
                            affected: link.conn.affected_rows(),
                            last_insert_id: link.conn.last_insert_id().filter(|id| *id != 0),
                            warnings: link.conn.get_warnings(),
                        })
                    })
                })
                .await
        })
    }

    /// Starts a statement that returns rows; the cursor streams them.
    pub fn query(self: &Arc<Self>, sql: String, params: Vec<Param>, batch: usize) -> Op<Arc<Cursor>> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        let id = CURSOR_IDS.fetch_add(1, Ordering::SeqCst);
        if self.cursor.compare_exchange(0, id, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Op::ready(Err(Failure::new(
                Kind::Busy,
                Operation::Executing,
                "busy",
                "a row reader is still open on this connection",
            )));
        }
        let session = self.clone();
        Op::spawn(move |signal| async move {
            let source = if params.is_empty() { Source::Text(sql) } else { Source::Adhoc(sql, params) };
            let opened = session.clone().stream(id, source, batch.max(1), signal).await;
            if opened.is_err() {
                session.release_cursor(id);
            }
            opened
        })
    }

    /// Prepares a statement for repeated use.
    pub fn prepare(self: &Arc<Self>, sql: String) -> Op<Arc<Prepared>> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        let session = self.clone();
        Op::spawn(move |signal| async move {
            let deadline = session.deadline();
            let mut guard = session.lock(&signal, Operation::Preparing).await?;
            let statement = session
                .guarded(&mut guard, &signal, deadline, Operation::Preparing, move |link: &mut Link| {
                    Box::pin(async move { link.conn.prep(sql).await })
                })
                .await?;
            let columns = statement.columns().iter().map(ColumnInfo::new).collect();
            Ok(Arc::new(Prepared {
                parameters: statement.num_params(),
                statement,
                columns,
                session: session.clone(),
                closed: AtomicBool::new(false),
            }))
        })
    }

    /// BEGIN with an isolation level for this transaction only.
    pub fn begin(self: &Arc<Self>, isolation: Isolation, read_only: bool) -> Op<()> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        if self.in_transaction() {
            return Op::ready(Err(Failure::new(
                Kind::Busy,
                Operation::Executing,
                "busy",
                "a transaction is already open on this connection",
            )));
        }
        let session = self.clone();
        Op::spawn(move |signal| async move {
            let deadline = session.deadline();
            let mut guard = session.lock(&signal, Operation::Executing).await?;
            session
                .guarded(&mut guard, &signal, deadline, Operation::Executing, move |link: &mut Link| {
                    Box::pin(async move {
                        if let Some(level) = isolation.sql() {
                            link.conn.query_drop(format!("SET TRANSACTION ISOLATION LEVEL {level}")).await?;
                        }
                        let mode = if read_only { "READ ONLY" } else { "READ WRITE" };
                        link.conn.query_drop(format!("START TRANSACTION {mode}")).await
                    })
                })
                .await?;
            session.transaction.store(OPEN_TRANSACTION, Ordering::SeqCst);
            Ok(())
        })
    }

    /// COMMIT (true) or ROLLBACK (false) of the open transaction. One that
    /// completed is reported as completed, even when it was interrupted. One
    /// interrupted without an answer leaves the transaction's state unknown:
    /// the connection is dropped, and a COMMIT fails with MYSQL_COMMIT_UNKNOWN.
    pub fn finish(self: &Arc<Self>, commit: bool) -> Op<()> {
        let operation = if commit { Operation::Committing } else { Operation::RollingBack };
        if let Err(mut failure) = self.admit() {
            failure.operation = operation;
            return Op::ready(Err(failure));
        }
        let session = self.clone();
        Op::spawn(move |signal| async move {
            let deadline = session.deadline();
            let mut guard = session.lock(&signal, operation).await?;
            let sql = if commit { "COMMIT" } else { "ROLLBACK" };
            let result = session
                .guarded(&mut guard, &signal, deadline, operation, move |link: &mut Link| {
                    Box::pin(async move { link.conn.query_drop(sql).await })
                })
                .await;
            session.transaction.store(NO_TRANSACTION, Ordering::SeqCst);
            match result {
                Err(failure) if failure.interrupted => {
                    guard.take();
                    Err(unsettled_end(failure, commit))
                }
                other => other,
            }
        })
    }

    /// Leaves an open transaction behind: the next operation rolls it back.
    pub fn abandon_transaction(&self) {
        let _ = self.transaction.compare_exchange(
            OPEN_TRANSACTION,
            ABANDONED_TRANSACTION,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    /// COM_PING.
    pub fn ping(self: &Arc<Self>) -> Op<()> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        let session = self.clone();
        Op::spawn(move |signal| async move {
            let deadline = session.deadline();
            let mut guard = session.lock(&signal, Operation::Executing).await?;
            session
                .guarded(&mut guard, &signal, deadline, Operation::Executing, |link: &mut Link| {
                    Box::pin(async move { link.conn.ping().await })
                })
                .await
        })
    }

    /// Closes: running operations are interrupted, then QUIT is sent, all
    /// within about interrupt_grace + close_timeout. Repeated calls do nothing.
    pub fn close(self: &Arc<Self>) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shutdown.raise();
        let session = self.clone();
        crate::runtime::runtime().spawn(async move {
            let bound = session.config.close_timeout + session.config.interrupt_grace;
            let link = tokio::time::timeout(bound, session.link.lock()).await;
            if let Ok(mut link) = link
                && let Some(link) = link.take()
            {
                let _ = tokio::time::timeout(session.config.close_timeout, link.conn.disconnect()).await;
            }
            session.closing.send_replace(true);
        });
    }

    /// Completes when close() has finished; true if the session is closed.
    pub fn settled(self: &Arc<Self>) -> Op<bool> {
        let session = self.clone();
        Op::spawn(move |signal| async move {
            if !session.closed() {
                return Ok(false);
            }
            let mut done = session.closing.subscribe();
            tokio::select! {
                _ = done.wait_for(|closed| *closed) => Ok(true),
                _ = signal.wait() => Err(Failure::new(Kind::Cancelled, Operation::Closing, "MYSQL_CANCELLED",
                    "waiting for close was cancelled")),
            }
        })
    }

    fn deadline(&self) -> Option<Instant> {
        self.config.statement_timeout.map(|limit| Instant::now() + limit)
    }

    fn release_cursor(&self, id: u64) {
        let _ = self.cursor.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Takes the connection in FIFO order; a cancellation or close stops the wait.
    async fn lock(&self, signal: &OpSignal, operation: Operation) -> Result<OwnedMutexGuard<Option<Link>>, Failure> {
        let mut guard = tokio::select! {
            guard = self.link.clone().lock_owned() => guard,
            _ = signal.wait() => return Err(Failure::new(Kind::Cancelled, operation, "MYSQL_CANCELLED",
                "the operation was cancelled before it started")),
            _ = self.shutdown.wait() => return Err(Failure::new(Kind::Connection, operation, "closed",
                "the connection was closed")),
        };
        let Some(link) = guard.as_mut() else {
            return Err(if self.closed() {
                Failure::new(Kind::Connection, operation, "closed", "the connection was closed")
            } else {
                lost(operation)
            });
        };
        if self.transaction.load(Ordering::SeqCst) == ABANDONED_TRANSACTION {
            if let Err(error) = link.conn.query_drop("ROLLBACK").await {
                guard.take();
                return Err(Failure::from_mysql(&error, Operation::RollingBack));
            }
            self.transaction.store(NO_TRANSACTION, Ordering::SeqCst);
        }
        Ok(guard)
    }

    /// Runs work on the locked connection with interruption; drops the
    /// connection when the work leaves it unusable.
    async fn guarded<T, W>(
        &self,
        guard: &mut OwnedMutexGuard<Option<Link>>,
        signal: &OpSignal,
        deadline: Option<Instant>,
        operation: Operation,
        work: W,
    ) -> Result<T, Failure>
    where
        W: for<'l> FnOnce(&'l mut Link) -> std::pin::Pin<Box<dyn Future<Output = mysql_async::Result<T>> + Send + 'l>>,
    {
        let link = guard.as_mut().ok_or_else(|| lost(operation))?;
        let result = self.interruptible(work(link), signal, deadline, operation, true).await;
        if let Err(failure) = &result
            && failure.breaks_connection()
        {
            guard.take();
        }
        result
    }

    /// Awaits future unless cancelled, timed out or shut down; then KILL QUERY
    /// and a bounded wait for the statement to stop. `whole` says that the
    /// future is the entire statement, so its success means the statement
    /// completed (and is reported so, even after KILL QUERY); a row read is
    /// only a step of a running statement.
    async fn interruptible<T, F, S>(
        &self,
        future: F,
        signal: &S,
        deadline: Option<Instant>,
        operation: Operation,
        whole: bool,
    ) -> Result<T, Failure>
    where
        F: Future<Output = mysql_async::Result<T>>,
        S: Watch,
    {
        tokio::pin!(future);
        let timer = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(timer);
        let reason = tokio::select! {
            result = &mut future => return result.map_err(|error| Failure::from_mysql(&error, operation)),
            _ = Watch::wait(signal) => Kind::Cancelled,
            _ = self.shutdown.wait() => Kind::Connection,
            _ = &mut timer => Kind::Timeout,
        };
        self.interrupts.fetch_add(1, Ordering::SeqCst);
        let kill = kill_query(self.config.clone(), self.thread_id);
        let settled = tokio::time::timeout(self.config.interrupt_grace, async {
            let (result, _) = tokio::join!(&mut future, kill);
            result
        })
        .await;
        after_interrupt(reason, operation, whole, settled.ok())
    }

    /// Opens a result set and streams it into a cursor.
    async fn stream(
        self: Arc<Self>,
        id: u64,
        source: Source,
        batch: usize,
        signal: Arc<OpSignal>,
    ) -> Result<Arc<Cursor>, Failure> {
        let deadline = self.deadline();
        let mut guard = self.lock(&signal, Operation::Executing).await?;
        let (opened_tx, mut opened_rx) = mpsc::channel::<Result<Vec<ColumnInfo>, Failure>>(1);
        let (rows_tx, rows_rx) = mpsc::channel::<Result<Vec<Vec<Cell>>, Failure>>(1);
        let stop = Arc::new(Signal::default());
        let session = self.clone();
        let stopping = stop.clone();
        // The streaming task keeps the connection until the result is read
        // through (or abandoned), so later operations wait for it.
        crate::runtime::runtime().spawn(async move {
            let outcome =
                session.pump(&mut guard, source, batch, &signal, deadline, &stopping, &opened_tx, &rows_tx).await;
            if let Err(failure) = outcome {
                if failure.breaks_connection() {
                    guard.take();
                }
                let _ = opened_tx.send(Err(failure.clone())).await;
                let _ = rows_tx.send(Err(failure)).await;
            }
            drop(guard);
        });
        match opened_rx.recv().await {
            Some(Ok(columns)) => Ok(Arc::new(Cursor {
                id,
                columns,
                rows: Mutex::new(rows_rx),
                ended: AtomicBool::new(false),
                stop,
                session: self.clone(),
            })),
            Some(Err(failure)) => Err(failure),
            None => Err(lost(Operation::Executing)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn pump(
        &self,
        guard: &mut OwnedMutexGuard<Option<Link>>,
        source: Source,
        batch: usize,
        signal: &OpSignal,
        deadline: Option<Instant>,
        stop: &Signal,
        opened: &mpsc::Sender<Result<Vec<ColumnInfo>, Failure>>,
        rows: &mpsc::Sender<Result<Vec<Vec<Cell>>, Failure>>,
    ) -> Result<(), Failure> {
        let link = guard.as_mut().ok_or_else(|| lost(Operation::Executing))?;
        match source {
            Source::Text(sql) => {
                let result = self
                    .interruptible(link.conn.query_iter(sql), signal, deadline, Operation::Executing, false)
                    .await?;
                self.drain(result, batch, deadline, stop, opened, rows).await
            }
            Source::Adhoc(sql, params) => {
                let (statement, once) = self
                    .interruptible(
                        cached(link, &sql, self.config.statement_cache),
                        signal,
                        deadline,
                        Operation::Preparing,
                        true,
                    )
                    .await?;
                let outcome = async {
                    arity(&statement, params.len())
                        .map_err(|error| Failure::from_mysql(&error, Operation::Executing))?;
                    let values: Vec<Value> = params.into_iter().map(Param::into_value).collect();
                    let result = self
                        .interruptible(
                            link.conn.exec_iter(&statement, Params::Positional(values)),
                            signal,
                            deadline,
                            Operation::Executing,
                            false,
                        )
                        .await?;
                    self.drain(result, batch, deadline, stop, opened, rows).await
                }
                .await;
                if once && outcome.as_ref().err().is_none_or(|failure| !failure.breaks_connection()) {
                    // Not kept in the cache (statement_cache 0): closed once its rows are read.
                    let _ = link.conn.close(statement).await;
                }
                outcome
            }
            Source::Prepared(statement, params) => {
                arity(&statement, params.len()).map_err(|error| Failure::from_mysql(&error, Operation::Executing))?;
                let values: Vec<Value> = params.into_iter().map(Param::into_value).collect();
                let result = self
                    .interruptible(
                        link.conn.exec_iter(&statement, Params::Positional(values)),
                        signal,
                        deadline,
                        Operation::Executing,
                        false,
                    )
                    .await?;
                self.drain(result, batch, deadline, stop, opened, rows).await
            }
        }
    }

    /// Sends the columns, then batches of rows, then an empty batch at the
    /// end. When the program stops reading, the rest is read and dropped for a
    /// short while, then the statement is killed.
    async fn drain<P: mysql_async::prelude::Protocol>(
        &self,
        mut result: QueryResult<'_, '_, P>,
        batch: usize,
        deadline: Option<Instant>,
        stop: &Signal,
        opened: &mpsc::Sender<Result<Vec<ColumnInfo>, Failure>>,
        rows: &mpsc::Sender<Result<Vec<Vec<Cell>>, Failure>>,
    ) -> Result<(), Failure> {
        let columns: Vec<ColumnInfo> =
            result.columns().map(|c| c.iter().map(ColumnInfo::new).collect()).unwrap_or_default();
        if opened.send(Ok(columns.clone())).await.is_err() {
            // Nobody will read: discard the answer.
            return self.discard(result, deadline).await;
        }
        let mut pending: Vec<Vec<Cell>> = Vec::with_capacity(batch);
        loop {
            let step = {
                let next = self.interruptible(result.next(), &NeverOp, deadline, Operation::Fetching, false);
                tokio::select! {
                    row = next => Step::Row(row),
                    _ = stop.wait() => Step::Stop,
                }
            };
            let row = match step {
                Step::Stop => return self.discard(result, deadline).await,
                Step::Row(row) => row?,
            };
            let Some(row) = row else { break };
            let cells = row
                .unwrap()
                .into_iter()
                .zip(columns.iter())
                .map(|(value, column)| column.cell(value))
                .collect::<Result<Vec<_>, _>>()?;
            pending.push(cells);
            if pending.len() >= batch {
                let full = std::mem::replace(&mut pending, Vec::with_capacity(batch));
                let delivered = tokio::select! {
                    sent = rows.send(Ok(full)) => sent.is_ok(),
                    _ = stop.wait() => false,
                };
                if !delivered {
                    return self.discard(result, deadline).await;
                }
            }
        }
        // Later result sets (CALL) are read and dropped.
        self.interruptible(result.drop_result(), &NeverOp, deadline, Operation::Fetching, false).await?;
        if !pending.is_empty() && rows.send(Ok(pending)).await.is_err() {
            return Ok(());
        }
        let _ = rows.send(Ok(Vec::new())).await;
        Ok(())
    }

    /// Reads and drops the rest of an answer nobody wants, bounded in time.
    async fn discard<P: mysql_async::prelude::Protocol>(
        &self,
        result: QueryResult<'_, '_, P>,
        deadline: Option<Instant>,
    ) -> Result<(), Failure> {
        let quick = Instant::now() + Duration::from_millis(200);
        let limit = deadline.map_or(quick, |deadline| deadline.min(quick));
        let dropping = result.drop_result();
        tokio::pin!(dropping);
        if let Ok(done) = tokio::time::timeout_at(limit.into(), &mut dropping).await {
            return done.map_err(|error| Failure::from_mysql(&error, Operation::Fetching));
        }
        self.interrupts.fetch_add(1, Ordering::SeqCst);
        let kill = kill_query(self.config.clone(), self.thread_id);
        let settled = tokio::time::timeout(self.config.interrupt_grace, async {
            let (result, _) = tokio::join!(&mut dropping, kill);
            result
        })
        .await;
        match settled {
            Ok(Ok(())) | Ok(Err(mysql_async::Error::Server(_))) => Ok(()),
            _ => {
                let mut failure = lost(Operation::Fetching);
                failure.connection_lost = true;
                Err(failure)
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Released without close(): say goodbye in the background.
        if let Ok(mut link) = self.link.try_lock()
            && let Some(link) = link.take()
        {
            let bound = self.config.close_timeout;
            crate::runtime::runtime().spawn(async move {
                let _ = tokio::time::timeout(bound, link.conn.disconnect()).await;
            });
        }
    }
}

/// A signal that is never raised (row reads are stopped through the cursor).
struct NeverOp;

trait Watch {
    fn wait(&self) -> impl Future<Output = ()> + Send;
}

impl Watch for OpSignal {
    fn wait(&self) -> impl Future<Output = ()> + Send {
        OpSignal::wait(self)
    }
}

impl Watch for NeverOp {
    fn wait(&self) -> impl Future<Output = ()> + Send {
        std::future::pending()
    }
}

enum Step<R> {
    Row(R),
    Stop,
}

enum Source {
    Text(String),
    Adhoc(String, Vec<Param>),
    Prepared(Statement, Vec<Param>),
}

/// What an interrupted operation reports. `settled` is its own result when it
/// ended within the grace after KILL QUERY, None when it did not (the
/// connection is then dropped). A whole statement the server completed is
/// reported as completed: its effects are applied, whatever stopped the wait.
fn after_interrupt<T>(
    reason: Kind,
    operation: Operation,
    whole: bool,
    settled: Option<mysql_async::Result<T>>,
) -> Result<T, Failure> {
    let (code, what) = match reason {
        Kind::Cancelled => ("MYSQL_CANCELLED", "the operation was cancelled"),
        Kind::Timeout => ("MYSQL_TIMEOUT", "the statement exceeded the statement timeout"),
        _ => ("closed", "the connection was closed"),
    };
    let mut failure = match settled {
        Some(Ok(value)) if whole => return Ok(value),
        Some(Ok(_)) | Some(Err(mysql_async::Error::Server(_))) => {
            Failure::new(reason, operation, code, format!("{what}; the server stopped the statement"))
        }
        _ => {
            let mut failure = Failure::new(
                reason,
                operation,
                code,
                format!("{what}; the statement did not stop in time, so the connection was dropped"),
            );
            failure.connection_lost = true;
            failure
        }
    };
    failure.interrupted = true;
    if reason == Kind::Connection {
        failure.connection_lost = true;
    }
    Err(failure)
}

/// The failure of an interrupted COMMIT or ROLLBACK. The transaction's state
/// on the server is not known, so the connection is dropped (the server rolls
/// back what is still open), and a COMMIT's outcome is reported as unknown.
fn unsettled_end(mut failure: Failure, commit: bool) -> Failure {
    failure.connection_lost = true;
    if commit {
        failure.kind = Kind::Connection;
        failure.code = "MYSQL_COMMIT_UNKNOWN".to_owned();
        failure.message =
            "COMMIT was interrupted and did not report back; whether it took effect is unknown, and the connection was dropped".to_owned();
    }
    failure
}

/// A statement for one-off SQL from the connection's cache, and whether it
/// is used once: with a cache of 0 it is not kept, and the caller closes it
/// after running it (COM_STMT_CLOSE before that would run a closed handle).
async fn cached(link: &mut Link, sql: &str, capacity: usize) -> mysql_async::Result<(Statement, bool)> {
    if let Some(index) = link.cache.iter().position(|(text, _)| text == sql) {
        let entry = link.cache.remove(index).expect("cached statement");
        let statement = entry.1.clone();
        link.cache.push_back(entry);
        return Ok((statement, false));
    }
    let statement = link.conn.prep(sql).await?;
    if capacity == 0 {
        return Ok((statement, true));
    }
    link.cache.push_back((sql.to_owned(), statement.clone()));
    while link.cache.len() > capacity {
        if let Some((_, old)) = link.cache.pop_front() {
            link.conn.close(old).await?;
        }
    }
    Ok((statement, false))
}

/// Whether the connection is still in step after a statement's result: it
/// succeeded, the server refused it, or it was refused before being sent.
fn in_step<T>(result: &mysql_async::Result<T>) -> bool {
    matches!(
        result,
        Ok(_)
            | Err(mysql_async::Error::Server(_))
            | Err(mysql_async::Error::Driver(mysql_async::DriverError::StmtParamsMismatch { .. }))
    )
}

/// Refuses a wrong number of values before anything is sent: mysql_async
/// detects it only after the connection's state has moved on.
fn arity(statement: &Statement, supplied: usize) -> mysql_async::Result<()> {
    let required = statement.num_params();
    if usize::from(required) == supplied {
        Ok(())
    } else {
        Err(mysql_async::Error::Driver(mysql_async::DriverError::StmtParamsMismatch { required, supplied }))
    }
}

/// KILL QUERY on a fresh connection, bounded by the interrupt grace.
async fn kill_query(config: Arc<Config>, thread: u32) {
    let grace = config.interrupt_grace;
    let _ = tokio::time::timeout(grace, async move {
        let mut side = Conn::new(config.opts()).await?;
        side.query_drop(format!("KILL QUERY {thread}")).await?;
        side.disconnect().await
    })
    .await;
}

fn lost(operation: Operation) -> Failure {
    let mut failure = Failure::new(
        Kind::Connection,
        operation,
        "MYSQL_LOST",
        "the connection was lost by an earlier failure or interruption",
    );
    failure.connection_lost = true;
    failure
}

/// A statement prepared by the program.
#[derive(Debug)]
pub struct Prepared {
    statement: Statement,
    parameters: u16,
    columns: Vec<ColumnInfo>,
    session: Arc<Session>,
    closed: AtomicBool,
}

impl Prepared {
    pub fn parameters(&self) -> u16 {
        self.parameters
    }

    /// The result columns, as described when preparing.
    pub fn columns(&self) -> &[ColumnInfo] {
        &self.columns
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst) || self.session.closed()
    }

    fn admit(&self) -> Result<(), Failure> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(Failure::new(Kind::Connection, Operation::Executing, "closed", "the statement was closed"));
        }
        self.session.admit()
    }

    /// Runs it for a statement without rows.
    pub fn execute(self: &Arc<Self>, params: Vec<Param>) -> Op<Execution> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        let prepared = self.clone();
        Op::spawn(move |signal| async move {
            let session = &prepared.session;
            let deadline = session.deadline();
            let mut guard = session.lock(&signal, Operation::Executing).await?;
            let statement = prepared.statement.clone();
            session
                .guarded(&mut guard, &signal, deadline, Operation::Executing, move |link: &mut Link| {
                    Box::pin(async move {
                        arity(&statement, params.len())?;
                        let values: Vec<Value> = params.into_iter().map(Param::into_value).collect();
                        let result = link.conn.exec_iter(&statement, Params::Positional(values)).await?;
                        result.drop_result().await?;
                        Ok(Execution {
                            affected: link.conn.affected_rows(),
                            last_insert_id: link.conn.last_insert_id().filter(|id| *id != 0),
                            warnings: link.conn.get_warnings(),
                        })
                    })
                })
                .await
        })
    }

    /// Runs it and streams its rows.
    pub fn query(self: &Arc<Self>, params: Vec<Param>, batch: usize) -> Op<Arc<Cursor>> {
        if let Err(failure) = self.admit() {
            return Op::ready(Err(failure));
        }
        let session = self.session.clone();
        let id = CURSOR_IDS.fetch_add(1, Ordering::SeqCst);
        if session.cursor.compare_exchange(0, id, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Op::ready(Err(Failure::new(
                Kind::Busy,
                Operation::Executing,
                "busy",
                "a row reader is still open on this connection",
            )));
        }
        let statement = self.statement.clone();
        Op::spawn(move |signal| async move {
            let opened = session.clone().stream(id, Source::Prepared(statement, params), batch.max(1), signal).await;
            if opened.is_err() {
                session.release_cursor(id);
            }
            opened
        })
    }

    /// Closes it on the server (COM_STMT_CLOSE) after running operations.
    pub fn close(self: &Arc<Self>) {
        if self.closed.swap(true, Ordering::SeqCst) || self.session.closed() {
            return;
        }
        let session = self.session.clone();
        let statement = self.statement.clone();
        crate::runtime::runtime().spawn(async move {
            let mut link = session.link.lock().await;
            if let Some(link) = link.as_mut() {
                let _ = link.conn.close(statement).await;
            }
        });
    }
}

/// Rows of one result, streamed in batches.
#[derive(Debug)]
pub struct Cursor {
    id: u64,
    columns: Vec<ColumnInfo>,
    rows: Mutex<mpsc::Receiver<Result<Vec<Vec<Cell>>, Failure>>>,
    ended: AtomicBool,
    stop: Arc<Signal>,
    session: Arc<Session>,
}

impl Cursor {
    pub fn columns(&self) -> &[ColumnInfo] {
        &self.columns
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    pub fn closed(&self) -> bool {
        self.stop.raised()
    }

    /// The next batch; empty at the end.
    pub fn fetch(self: &Arc<Self>) -> Op<Vec<Vec<Cell>>> {
        if self.closed() {
            return Op::ready(Err(Failure::new(
                Kind::Connection,
                Operation::Fetching,
                "closed",
                "the row reader was closed",
            )));
        }
        if self.ended() {
            return Op::ready(Ok(Vec::new()));
        }
        let cursor = self.clone();
        Op::spawn(move |signal| async move {
            let mut rows = tokio::select! {
                rows = cursor.rows.lock() => rows,
                _ = signal.wait() => return Err(Failure::new(Kind::Cancelled, Operation::Fetching, "MYSQL_CANCELLED", "fetching was cancelled")),
            };
            let batch = tokio::select! {
                batch = rows.recv() => batch,
                _ = signal.wait() => return Err(Failure::new(Kind::Cancelled, Operation::Fetching, "MYSQL_CANCELLED", "fetching was cancelled")),
                _ = cursor.stop.wait() => return Err(Failure::new(Kind::Connection, Operation::Fetching, "closed", "the row reader was closed")),
            };
            match batch {
                Some(Ok(batch)) => {
                    if batch.is_empty() {
                        cursor.finish();
                    }
                    Ok(batch)
                }
                Some(Err(failure)) => {
                    cursor.finish();
                    Err(failure)
                }
                None => {
                    cursor.finish();
                    Err(lost(Operation::Fetching))
                }
            }
        })
    }

    fn finish(&self) {
        self.ended.store(true, Ordering::SeqCst);
        self.session.release_cursor(self.id);
    }

    /// Stops reading; the rest of the answer is dropped in the background.
    pub fn close(&self) {
        self.stop.raise();
        self.session.release_cursor(self.id);
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mysql_async::{DriverError, Error, ServerError};

    fn killed() -> Error {
        Error::Server(ServerError {
            code: 1317,
            message: "Query execution was interrupted".into(),
            state: "70100".into(),
        })
    }

    #[test]
    fn a_statement_that_completed_after_kill_query_is_reported_as_completed() {
        for reason in [Kind::Timeout, Kind::Cancelled, Kind::Connection] {
            assert_eq!(after_interrupt(reason, Operation::Committing, true, Some(Ok(7))), Ok(7), "{reason:?}");
        }
    }

    #[test]
    fn a_row_step_that_completed_does_not_hide_the_interruption() {
        let failure = after_interrupt(Kind::Timeout, Operation::Fetching, false, Some(Ok(7))).unwrap_err();
        assert_eq!((failure.kind, failure.code.as_str()), (Kind::Timeout, "MYSQL_TIMEOUT"));
        assert!(failure.interrupted && !failure.connection_lost);
    }

    #[test]
    fn a_stopped_statement_keeps_the_connection_and_one_that_did_not_stop_drops_it() {
        let stopped =
            after_interrupt::<()>(Kind::Timeout, Operation::Executing, true, Some(Err(killed()))).unwrap_err();
        assert_eq!((stopped.kind, stopped.code.as_str()), (Kind::Timeout, "MYSQL_TIMEOUT"));
        assert!(stopped.interrupted && !stopped.connection_lost);
        let broken = Some(Err(Error::Driver(DriverError::ConnectionClosed)));
        let dropped = after_interrupt::<()>(Kind::Cancelled, Operation::Executing, true, broken).unwrap_err();
        assert_eq!((dropped.kind, dropped.code.as_str()), (Kind::Cancelled, "MYSQL_CANCELLED"));
        assert!(dropped.interrupted && dropped.connection_lost);
        let late = after_interrupt::<()>(Kind::Timeout, Operation::Executing, true, None).unwrap_err();
        assert!(late.interrupted && late.connection_lost);
        let closing = after_interrupt::<()>(Kind::Connection, Operation::Executing, true, Some(Err(killed())));
        let closing = closing.unwrap_err();
        assert_eq!(closing.code, "closed");
        assert!(closing.interrupted && closing.connection_lost);
    }

    #[test]
    fn an_interrupted_commit_without_an_answer_is_of_unknown_outcome() {
        for reason in [Kind::Timeout, Kind::Cancelled, Kind::Connection] {
            for settled in [Some(Err(killed())), None] {
                let failure = after_interrupt::<()>(reason, Operation::Committing, true, settled).unwrap_err();
                let commit = unsettled_end(failure.clone(), true);
                assert_eq!((commit.kind, commit.code.as_str()), (Kind::Connection, "MYSQL_COMMIT_UNKNOWN"));
                assert!(commit.connection_lost && commit.breaks_connection());
                let rollback = unsettled_end(failure, false);
                assert_eq!(rollback.kind, reason);
                assert!(rollback.connection_lost);
            }
        }
    }

    #[test]
    fn in_step_tells_a_usable_connection_from_a_broken_one() {
        assert!(in_step(&Ok::<(), Error>(())));
        assert!(in_step::<()>(&Err(killed())));
        let mismatch = DriverError::StmtParamsMismatch { required: 2, supplied: 1 };
        assert!(in_step::<()>(&Err(Error::Driver(mismatch))));
        assert!(!in_step::<()>(&Err(Error::Driver(DriverError::ConnectionClosed))));
    }
}
