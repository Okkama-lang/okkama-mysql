//! Against a real server (scripts/mysql-up.sh, or the CI service). Settings
//! come from MYSQL_TEST_* variables with the local test defaults. Without a
//! server the tests say so and pass, unless MYSQL_TEST_REQUIRED=1 (CI), where
//! a missing server is a failure.
use mysql_core::{Cell, Config, Failure, Isolation, Kind, Param, Session, Tls};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn certs(name: &str) -> std::path::PathBuf {
    let dir = std::env::var("MYSQL_TEST_CERTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.test/certs"));
    dir.join(name)
}

fn config(user: &str) -> Config {
    let mut config = Config::new(env("MYSQL_TEST_HOST", "127.0.0.1"), user);
    config.port = env("MYSQL_TEST_PORT", "33061").parse().unwrap();
    config.password = Some(env("MYSQL_TEST_PASSWORD", "okkama-test-only"));
    config.database = Some("okkama_test".into());
    config.tls = Tls::Disabled;
    config.connect_timeout = Duration::from_secs(5);
    config.interrupt_grace = Duration::from_secs(2);
    config
}

fn server() -> bool {
    let reachable = std::net::TcpStream::connect_timeout(
        &format!("{}:{}", env("MYSQL_TEST_HOST", "127.0.0.1"), env("MYSQL_TEST_PORT", "33061")).parse().unwrap(),
        Duration::from_secs(2),
    )
    .is_ok();
    if !reachable {
        assert!(env("MYSQL_TEST_REQUIRED", "0") != "1", "MYSQL_TEST_REQUIRED=1 but no MySQL server is reachable");
        eprintln!("SKIPPED: no MySQL server at MYSQL_TEST_HOST:MYSQL_TEST_PORT (start scripts/mysql-up.sh)");
    }
    reachable
}

fn open(config: Config) -> Arc<Session> {
    Session::connect(config).outcome().expect("connect")
}

fn rows(session: &Arc<Session>, sql: &str, params: Vec<Param>) -> Vec<Vec<Cell>> {
    let cursor = session.query(sql.into(), params, 2).outcome().expect("query");
    let mut all = Vec::new();
    loop {
        let batch = cursor.fetch().outcome().expect("fetch");
        if batch.is_empty() {
            return all;
        }
        all.extend(batch);
    }
}

fn int(value: i128) -> Cell {
    Cell::Integer(value)
}

#[test]
fn select_reads_rows_and_column_metadata() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let cursor = session
        .query("SELECT id, name, age, balance FROM people WHERE id <= ? ORDER BY id".into(), vec![Param::Int(3)], 2)
        .outcome()
        .unwrap();
    let names: Vec<_> =
        cursor.columns().iter().map(|c| (c.name.clone(), c.declaration.clone(), c.nullable())).collect();
    assert_eq!(
        names,
        vec![
            ("id".into(), "bigint unsigned".into(), false),
            ("name".into(), "varchar".into(), false),
            ("age".into(), "int".into(), true),
            ("balance".into(), "decimal(20,4)".into(), false),
        ]
    );
    assert_eq!(cursor.columns()[0].original_table, "people");
    let first = cursor.fetch().outcome().unwrap();
    assert_eq!(first.len(), 2);
    // Ada's balance moves when the README quickstart runs on the same server.
    assert_eq!(first[0][..3], [int(1), Cell::Text("Ada".into()), int(36)]);
    assert!(matches!(&first[0][3], Cell::Decimal(text) if text.contains('.')));
    let second = cursor.fetch().outcome().unwrap();
    assert_eq!(second, vec![vec![int(3), Cell::Text("Linus".into()), Cell::Null, Cell::Decimal("0.0001".into())]]);
    assert!(cursor.fetch().outcome().unwrap().is_empty());
    assert!(cursor.ended());
}

#[test]
fn every_type_decodes_the_same_through_both_protocols() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let text = rows(&session, "SELECT * FROM kinds ORDER BY id", vec![]);
    let binary = rows(&session, "SELECT * FROM kinds WHERE id > ? ORDER BY id", vec![Param::Int(0)]);
    assert_eq!(text, binary);
    let expected = vec![
        int(1),
        int(-128),
        int(255),
        int(1),
        int(-32768),
        int(-8388608),
        int(-2147483648),
        int(4294967295),
        int(i128::from(i64::MIN)),
        int(i128::from(u64::MAX)),
        Cell::Decimal("-12345678901234567890123456789012345.123456789012345678901234567890".into()),
        Cell::Float(1.5),
        Cell::Float(std::f64::consts::E),
        int(0b101000000001),
        Cell::Text("abcd".into()),
        Cell::Text("Grüße, мир".into()),
        Cell::Text("long text".into()),
        Cell::Bytes(vec![0x00, 0xFF, 0x10, 0xAB]),
        Cell::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        Cell::Bytes(vec![0x00, 0x01, 0x02]),
        Cell::Text("green".into()),
        Cell::Text("a,c".into()),
        Cell::Text("{\"k\": [1, 2.5, null]}".into()),
        Cell::Temporal("2024-02-29".into()),
        Cell::Temporal("-838:59:59.000000".into()),
        Cell::Temporal("9999-12-31 23:59:59.999999".into()),
        Cell::Temporal("2038-01-19 03:14:07.123".into()),
        int(2155),
    ];
    assert_eq!(text[0], expected);
    assert_eq!(text[1][0], int(2));
    assert!(text[1][1..].iter().all(|cell| *cell == Cell::Null));
}

#[test]
fn parameters_round_trip_exactly() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let cells = rows(
        &session,
        "SELECT ?, ?, ?, ?, CAST(? AS BINARY), ?, CAST(? AS DECIMAL(65,0)), CAST(? AS DECIMAL(30,10)), ? IS NULL",
        vec![
            Param::Int(-7),
            Param::UInt(u64::MAX),
            Param::Float(0.1),
            Param::Text("Grüße".into()),
            Param::Bytes(vec![0, 255]),
            Param::Text("x'; DROP TABLE people; --".into()),
            Param::integer(123456789012345678901234567890),
            Param::Text("-1.5000000001".into()),
            Param::Null,
        ],
    );
    assert_eq!(cells.len(), 1);
    let row = &cells[0];
    assert_eq!(row[0], int(-7));
    assert_eq!(row[1], int(i128::from(u64::MAX)));
    assert_eq!(row[2], Cell::Float(0.1));
    assert_eq!(row[3], Cell::Text("Grüße".into()));
    assert_eq!(row[4], Cell::Bytes(vec![0, 255]));
    assert_eq!(row[5], Cell::Text("x'; DROP TABLE people; --".into()));
    assert_eq!(row[6], Cell::Decimal("123456789012345678901234567890".into()));
    assert_eq!(row[7], Cell::Decimal("-1.5000000001".into()));
    assert_eq!(row[8], int(1));
}

#[test]
fn writes_report_affected_rows_and_insert_ids_and_transactions_end() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    session
        .execute(
            "CREATE TEMPORARY TABLE notes (id INT AUTO_INCREMENT PRIMARY KEY, body VARCHAR(20) UNIQUE)".into(),
            vec![],
        )
        .outcome()
        .unwrap();
    let first = session
        .execute(
            "INSERT INTO notes (body) VALUES (?), (?)".into(),
            vec![Param::Text("a".into()), Param::Text("b".into())],
        )
        .outcome()
        .unwrap();
    assert_eq!(first.affected, 2);
    assert_eq!(first.last_insert_id, Some(1));
    let update = session.execute("UPDATE notes SET body = CONCAT(body, '!')".into(), vec![]).outcome().unwrap();
    assert_eq!(update.affected, 2);
    assert_eq!(update.last_insert_id, None);
    let duplicate = session.execute("INSERT INTO notes (body) VALUES ('a!')".into(), vec![]).outcome().unwrap_err();
    assert_eq!((duplicate.kind, duplicate.code.as_str(), duplicate.number), (Kind::Constraint, "23000", 1062));
    assert!(!duplicate.message.contains("a!"), "server text must not leak values: {}", duplicate.message);

    session.begin(Isolation::Serializable, false).outcome().unwrap();
    assert!(session.in_transaction());
    session.execute("INSERT INTO notes (body) VALUES ('rolled')".into(), vec![]).outcome().unwrap();
    session.finish(false).outcome().unwrap();
    session.begin(Isolation::ServerDefault, false).outcome().unwrap();
    session.execute("INSERT INTO notes (body) VALUES ('kept')".into(), vec![]).outcome().unwrap();
    session.finish(true).outcome().unwrap();
    let bodies = rows(&session, "SELECT body FROM notes ORDER BY id", vec![]);
    assert_eq!(
        bodies,
        vec![vec![Cell::Text("a!".into())], vec![Cell::Text("b!".into())], vec![Cell::Text("kept".into())]]
    );

    // A transaction left behind is rolled back before the next operation.
    session.begin(Isolation::ReadCommitted, false).outcome().unwrap();
    session.execute("INSERT INTO notes (body) VALUES ('lost')".into(), vec![]).outcome().unwrap();
    session.abandon_transaction();
    let count = rows(&session, "SELECT COUNT(*) FROM notes", vec![]);
    assert_eq!(count, vec![vec![int(3)]]);
    // Read-only transactions refuse writes.
    session.begin(Isolation::ServerDefault, true).outcome().unwrap();
    let refused = session.execute("INSERT INTO people (name) VALUES ('ro')".into(), vec![]).outcome().unwrap_err();
    assert_eq!((refused.kind, refused.number), (Kind::Permission, 1792));
    session.finish(false).outcome().unwrap();
}

#[test]
fn server_errors_keep_sqlstate_and_portable_kind() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let syntax: Failure = session.execute("SELEC 1".into(), vec![]).outcome().unwrap_err();
    assert_eq!((syntax.kind, syntax.code.as_str(), syntax.number), (Kind::Syntax, "42000", 1064));
    let missing = session.query("SELECT * FROM nowhere".into(), vec![], 8).outcome().unwrap_err();
    assert_eq!((missing.kind, missing.code.as_str()), (Kind::Syntax, "42S02"));
    let reader = open(config("okkama_ro"));
    let denied = reader.execute("DELETE FROM people".into(), vec![]).outcome().unwrap_err();
    assert_eq!((denied.kind, denied.code.as_str(), denied.number), (Kind::Permission, "42000", 1142));
    // Without values a statement goes through the text protocol, where ? is not a placeholder.
    let literal = session.execute("SELECT ?".into(), vec![]).outcome().unwrap_err();
    assert_eq!(literal.number, 1064);
    let mismatch = session.execute("SELECT ?, ?".into(), vec![Param::Int(1)]).outcome().unwrap_err();
    assert_eq!((mismatch.kind, mismatch.code.as_str()), (Kind::Data, "MYSQL_PARAMETER_COUNT"));
    // The connection survives all of these.
    assert_eq!(rows(&session, "SELECT 1", vec![]), vec![vec![int(1)]]);
    let mut wrong = config("okkama");
    wrong.password = Some("not-the-password".into());
    let refused = Session::connect(wrong).outcome().unwrap_err();
    assert_eq!((refused.kind, refused.code.as_str(), refused.number), (Kind::Permission, "28000", 1045));
}

#[test]
fn tls_verifies_the_server_certificate() {
    if !server() {
        return;
    }
    let mut verified = config("okkama_tls");
    verified.tls = Tls::VerifyIdentity;
    verified.ca_file = Some(certs("ca.pem"));
    let session = open(verified.clone());
    let cipher = rows(&session, "SHOW SESSION STATUS LIKE 'Ssl_version'", vec![]);
    assert!(matches!(&cipher[0][1], Cell::Text(version) if version.starts_with("TLSv1.")), "{cipher:?}");

    let mut by_name = verified.clone();
    by_name.host = "localhost".into();
    open(by_name);

    let mut untrusted = verified.clone();
    untrusted.ca_file = Some(certs("other-ca.pem"));
    let failure = Session::connect(untrusted).outcome().unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str()), (Kind::Connection, "MYSQL_TLS_CERTIFICATE"));

    let mut bundled_roots = verified.clone();
    bundled_roots.ca_file = None;
    let failure = Session::connect(bundled_roots).outcome().unwrap_err();
    assert_eq!(failure.code, "MYSQL_TLS_CERTIFICATE", "a private CA is not in the bundled roots");

    let mut plain = verified.clone();
    plain.tls = Tls::Disabled;
    let failure = Session::connect(plain).outcome().unwrap_err();
    assert_eq!((failure.kind, failure.number), (Kind::Permission, 1045), "REQUIRE SSL user over plain TCP");
}

#[test]
fn statement_timeout_kills_the_query_and_keeps_the_connection() {
    if !server() {
        return;
    }
    let mut limited = config("okkama");
    limited.statement_timeout = Some(Duration::from_millis(300));
    let session = open(limited);
    let started = Instant::now();
    // SLEEP inside a query that reads a table fails when killed (1317).
    let failure =
        session.execute("SELECT 1 FROM people WHERE id = 1 AND SLEEP(10)".into(), vec![]).outcome().unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str()), (Kind::Timeout, "MYSQL_TIMEOUT"));
    assert!(failure.interrupted);
    assert!(!failure.connection_lost);
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert_eq!(session.interrupts(), 1);
    assert_eq!(rows(&session, "SELECT 2", vec![]), vec![vec![int(2)]]);
}

#[test]
fn a_statement_the_server_completes_after_kill_query_is_reported_as_completed() {
    if !server() {
        return;
    }
    let mut limited = config("okkama");
    limited.statement_timeout = Some(Duration::from_millis(300));
    let session = open(limited);
    let started = Instant::now();
    // A bare SLEEP that is killed returns 1 and the statement succeeds: the
    // server completed it, so it is not reported as a timeout.
    let done = session.execute("SELECT SLEEP(10)".into(), vec![]).outcome().expect("completed after KILL QUERY");
    assert_eq!(done.affected, 0);
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert_eq!(session.interrupts(), 1);
    assert_eq!(rows(&session, "SELECT 2", vec![]), vec![vec![int(2)]]);
}

#[test]
fn statement_cache_zero_runs_parameterized_one_off_statements() {
    if !server() {
        return;
    }
    let mut uncached = config("okkama");
    uncached.statement_cache = 0;
    let session = open(uncached);
    for (id, name) in [(1, "Ada"), (2, "Grace"), (1, "Ada")] {
        let found = rows(&session, "SELECT name FROM people WHERE id = ?", vec![Param::Int(id)]);
        assert_eq!(found, vec![vec![Cell::Text(name.into())]]);
    }
    session.execute("CREATE TEMPORARY TABLE once (n INT)".into(), vec![]).outcome().unwrap();
    for n in 0..3 {
        let written = session.execute("INSERT INTO once VALUES (?)".into(), vec![Param::Int(n)]).outcome().unwrap();
        assert_eq!(written.affected, 1);
    }
    let failed = session.execute("INSERT INTO once VALUES (? + ?)".into(), vec![Param::Int(1)]).outcome().unwrap_err();
    assert_eq!(failed.code, "MYSQL_PARAMETER_COUNT");
    // Every statement prepared for one use was closed after it ran.
    let status = rows(&session, "SHOW SESSION STATUS LIKE 'Com_stmt_%'", vec![]);
    let count = |name: &str| status.iter().find(|row| row[0] == Cell::Text(name.into())).map(|row| row[1].clone());
    // 3 reads, 3 writes and the refused one: each prepared once and closed.
    assert_eq!(count("Com_stmt_execute"), Some(Cell::Text("6".into())), "{status:?}");
    assert_eq!(count("Com_stmt_close"), Some(Cell::Text("7".into())), "{status:?}");
}

#[test]
fn cancellation_releases_the_waiter_and_stops_the_server() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let watcher = open(config("okkama"));
    let running = session.execute("SELECT 1 FROM people WHERE id = 1 AND SLEEP(20)".into(), vec![]);
    std::thread::sleep(Duration::from_millis(300));
    let thread = session.thread_id();
    let busy = rows(
        &watcher,
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID = ? AND INFO LIKE '%SLEEP(20)%'",
        vec![Param::UInt(thread.into())],
    );
    assert_eq!(busy, vec![vec![int(1)]]);
    let started = Instant::now();
    running.cancel();
    assert!(running.wait(Duration::from_secs(3)), "cancellation settles within the grace");
    let failure = running.take().unwrap().unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str()), (Kind::Cancelled, "MYSQL_CANCELLED"));
    assert!(started.elapsed() < Duration::from_secs(3));
    let idle = rows(
        &watcher,
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID = ? AND INFO LIKE '%SLEEP(20)%'",
        vec![Param::UInt(thread.into())],
    );
    assert_eq!(idle, vec![vec![int(0)]], "the server stopped executing");
    assert_eq!(rows(&session, "SELECT 3", vec![]), vec![vec![int(3)]]);
    // Dropping an operation cancels it too.
    let dropped = session.execute("SELECT SLEEP(20)".into(), vec![]);
    std::thread::sleep(Duration::from_millis(200));
    drop(dropped);
    let after = Instant::now();
    assert_eq!(rows(&session, "SELECT 4", vec![]), vec![vec![int(4)]]);
    assert!(after.elapsed() < Duration::from_secs(3));
}

#[test]
fn close_is_bounded_and_refuses_later_work() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let running = session.execute("SELECT 1 FROM people WHERE id = 1 AND SLEEP(30)".into(), vec![]);
    std::thread::sleep(Duration::from_millis(200));
    let started = Instant::now();
    session.close();
    assert!(session.settled().outcome().unwrap());
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    let failure = running.outcome().unwrap_err();
    assert_eq!(failure.code, "closed");
    assert_eq!(session.execute("SELECT 1".into(), vec![]).outcome().unwrap_err().code, "closed");
}

#[test]
fn an_open_cursor_makes_the_connection_busy_and_early_close_recovers() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let cursor = session
        .query(
            "SELECT a.n + 10 * b.n + 100 * c.n + 1000 * d.n + 10000 * e.n, REPEAT('x', 100) FROM (SELECT 0 n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) a, (SELECT 0 n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) b, (SELECT 0 n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) c, (SELECT 0 n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) d, (SELECT 0 n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) e".into(),
            vec![],
            256,
        )
        .outcome()
        .unwrap();
    assert_eq!(cursor.fetch().outcome().unwrap().len(), 256);
    let busy = session.execute("SELECT 1".into(), vec![]).outcome().unwrap_err();
    assert_eq!((busy.kind, busy.code.as_str()), (Kind::Busy, "busy"));
    cursor.close();
    let started = Instant::now();
    assert_eq!(rows(&session, "SELECT 5", vec![]), vec![vec![int(5)]]);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn prepared_statements_run_many_times_and_close() {
    if !server() {
        return;
    }
    let session = open(config("okkama"));
    let statement = session.prepare("SELECT name FROM people WHERE id = ?".into()).outcome().unwrap();
    assert_eq!(statement.parameters(), 1);
    assert_eq!(statement.columns()[0].name, "name");
    for (id, name) in [(1, "Ada"), (2, "Grace"), (3, "Linus")] {
        let cursor = statement.query(vec![Param::Int(id)], 8).outcome().unwrap();
        assert_eq!(cursor.fetch().outcome().unwrap(), vec![vec![Cell::Text(name.into())]]);
        assert!(cursor.fetch().outcome().unwrap().is_empty());
    }
    let none = statement.execute(vec![Param::Int(99)]).outcome().unwrap();
    assert_eq!(none.affected, 0);
    statement.close();
    assert!(statement.closed());
    assert_eq!(statement.query(vec![Param::Int(1)], 8).outcome().unwrap_err().code, "closed");
    let count = rows(&session, "SHOW SESSION STATUS LIKE 'Com_stmt_close'", vec![]);
    assert!(matches!(&count[0][1], Cell::Text(n) if n != "0"), "{count:?}");
}

#[test]
fn sessions_run_concurrently() {
    if !server() {
        return;
    }
    let started = Instant::now();
    let sessions: Vec<_> = (0..4).map(|_| open(config("okkama"))).collect();
    let ops: Vec<_> = sessions.iter().map(|s| s.execute("SELECT SLEEP(0.5)".into(), vec![])).collect();
    for op in ops {
        op.outcome().unwrap();
    }
    assert!(started.elapsed() < Duration::from_millis(1800), "{:?}", started.elapsed());
}
