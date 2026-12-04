//! Failures in the portable shape of Okkama's `db/error`: a kind, the
//! operation, a code (the server's SQLSTATE, or a `MYSQL_*` driver code) and a
//! driver-written message. Server message text is never forwarded, because
//! MySQL quotes values in it ("Duplicate entry 'alice' for key ...").
use mysql_async::{DriverError, Error, IoError};

/// `DbFailureKind`, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Connection,
    Constraint,
    Syntax,
    Data,
    Permission,
    Busy,
    Deadlock,
    Serialization,
    Timeout,
    Cancelled,
    Resource,
    Unsupported,
    Unexpected,
}

impl Kind {
    /// The `DbFailureKind` case name.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Connection => "connection",
            Kind::Constraint => "constraint",
            Kind::Syntax => "syntax",
            Kind::Data => "data",
            Kind::Permission => "permission",
            Kind::Busy => "busy",
            Kind::Deadlock => "deadlock",
            Kind::Serialization => "serialization",
            Kind::Timeout => "timeout",
            Kind::Cancelled => "cancelled",
            Kind::Resource => "resource",
            Kind::Unsupported => "unsupported",
            Kind::Unexpected => "unexpected",
        }
    }
}

/// `DbOperation`, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Connecting,
    Preparing,
    Executing,
    Fetching,
    Committing,
    RollingBack,
    Closing,
}

impl Operation {
    /// The `DbOperation` case name.
    pub fn name(self) -> &'static str {
        match self {
            Operation::Connecting => "connecting",
            Operation::Preparing => "preparing",
            Operation::Executing => "executing",
            Operation::Fetching => "fetching",
            Operation::Committing => "committing",
            Operation::RollingBack => "rolling_back",
            Operation::Closing => "closing",
        }
    }
}

/// One failure, ready for `DbFailure.detailed(kind, operation, code, message)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: Kind,
    pub operation: Operation,
    /// SQLSTATE for server errors, `MYSQL_*` otherwise.
    pub code: String,
    pub message: String,
    /// The MySQL error number, 0 when the server did not send one.
    pub number: u16,
    /// Set when the adapter dropped the connection after this failure.
    pub connection_lost: bool,
    /// Set when the operation had started on the server and was then
    /// interrupted (cancellation, statement timeout or close).
    pub interrupted: bool,
}

impl Failure {
    pub fn new(kind: Kind, operation: Operation, code: &str, message: impl Into<String>) -> Self {
        Self {
            kind,
            operation,
            code: code.to_owned(),
            message: message.into(),
            number: 0,
            connection_lost: false,
            interrupted: false,
        }
    }

    /// A server error by number and SQLSTATE.
    pub fn server(number: u16, state: &str, operation: Operation) -> Self {
        let code = if state.len() == 5 { state.to_owned() } else { "HY000".to_owned() };
        let what = describe(number);
        let message = if what.is_empty() {
            format!("MySQL rejected the operation (error {number})")
        } else {
            format!("MySQL rejected the operation (error {number}: {what})")
        };
        Self {
            kind: server_kind(number, &code),
            operation,
            code,
            message,
            number,
            connection_lost: false,
            interrupted: false,
        }
    }

    /// Any error of mysql_async.
    pub fn from_mysql(error: &Error, operation: Operation) -> Self {
        match error {
            Error::Server(server) => Self::server(server.code, &server.state, operation),
            Error::Io(IoError::Tls(_)) => Self::new(
                Kind::Connection,
                operation,
                "MYSQL_TLS",
                "TLS setup failed (certificate authority file or handshake)",
            ),
            Error::Io(IoError::Io(io)) => {
                let certificate = io
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                    .is_some_and(|tls| matches!(tls, rustls::Error::InvalidCertificate(_)));
                if certificate {
                    Self::new(
                        Kind::Connection,
                        operation,
                        "MYSQL_TLS_CERTIFICATE",
                        "the server certificate failed verification",
                    )
                } else if io.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) {
                    Self::new(Kind::Connection, operation, "MYSQL_TLS", "TLS handshake failed")
                } else {
                    Self::new(
                        Kind::Connection,
                        operation,
                        "MYSQL_IO",
                        format!("connection to MySQL failed or broke ({:?})", io.kind()),
                    )
                }
            }
            Error::Driver(driver) => Self::driver(driver, operation),
            Error::Url(_) => Self::new(Kind::Data, operation, "MYSQL_OPTIONS", "invalid connection options"),
            Error::Other(_) => Self::new(Kind::Unexpected, operation, "MYSQL_DRIVER", "MySQL driver failure"),
        }
    }

    fn driver(error: &DriverError, operation: Operation) -> Self {
        match error {
            DriverError::ConnectionClosed => {
                Self::new(Kind::Connection, operation, "MYSQL_CLOSED", "the server closed the connection")
            }
            DriverError::StmtParamsMismatch { required, supplied } => Self::new(
                Kind::Data,
                operation,
                "MYSQL_PARAMETER_COUNT",
                format!("the statement takes {required} parameters, {supplied} were given"),
            ),
            DriverError::StmtParamsNumberExceedsLimit { supplied } => Self::new(
                Kind::Resource,
                operation,
                "MYSQL_PARAMETER_LIMIT",
                format!("{supplied} parameters exceed the protocol limit of 65535"),
            ),
            DriverError::NoClientSslFlagFromServer => {
                Self::new(Kind::Connection, operation, "MYSQL_TLS_REFUSED", "the MySQL server does not offer TLS")
            }
            DriverError::UnknownAuthPlugin { .. } | DriverError::MysqlOldPasswordDisabled => Self::new(
                Kind::Unsupported,
                operation,
                "MYSQL_AUTH_PLUGIN",
                "the server asked for an unsupported authentication method",
            ),
            DriverError::CleartextPluginDisabled => Self::new(
                Kind::Permission,
                operation,
                "MYSQL_CLEARTEXT_REFUSED",
                "the server asked for a cleartext password, which the driver refuses",
            ),
            DriverError::LocalInfile(_) => {
                Self::new(Kind::Unsupported, operation, "MYSQL_LOCAL_INFILE", "LOAD DATA LOCAL INFILE is not supported")
            }
            DriverError::PacketTooLarge => {
                Self::new(Kind::Resource, operation, "MYSQL_PACKET_TOO_LARGE", "a packet exceeds max_allowed_packet")
            }
            other => Self::new(Kind::Unexpected, operation, "MYSQL_DRIVER", format!("MySQL driver failure: {other}")),
        }
    }

    /// Whether the connection can no longer be trusted after this failure.
    pub fn breaks_connection(&self) -> bool {
        self.connection_lost
            || matches!(
                self.code.as_str(),
                "MYSQL_IO" | "MYSQL_CLOSED" | "MYSQL_TLS" | "MYSQL_TLS_CERTIFICATE" | "MYSQL_DRIVER" | "MYSQL_LOST"
            )
            || matches!(self.number, 1053 | 1152 | 1153 | 1156 | 1159 | 1160 | 1161 | 2006 | 2013 | 4031)
    }
}

/// The portable kind of a server error: specific numbers first, then the
/// SQLSTATE class, as `db/postgres` does for PostgreSQL.
pub fn server_kind(number: u16, state: &str) -> Kind {
    match number {
        1213 => return Kind::Deadlock,
        1205 => return Kind::Busy,
        1317 => return Kind::Cancelled,
        3024 | 1969 | 1907 => return Kind::Timeout,
        1044 | 1045 | 1142 | 1143 | 1227 | 1370 | 1290 | 1792 | 1698 | 3118 => return Kind::Permission,
        1040 | 1203 | 1226 | 1037 | 1038 | 1041 | 1114 | 1135 | 3170 => return Kind::Resource,
        1048 | 1062 | 1022 | 1169 | 1216 | 1217 | 1451 | 1452 | 1364 | 1557 | 1586 | 3819 => {
            return Kind::Constraint;
        }
        1064 | 1146 | 1054 | 1049 | 1050 | 1051 | 1060 | 1061 | 1091 | 1149 | 1052 | 1305 | 1630 => {
            return Kind::Syntax;
        }
        1264 | 1265 | 1292 | 1366 | 1365 | 1406 | 1411 | 1690 | 3140 | 3141 | 3156 => return Kind::Data,
        1235 | 1178 | 1289 | 1295 => return Kind::Unsupported,
        1053 | 1152 | 1153 | 1156 | 1159 | 1160 | 1161 | 4031 => return Kind::Connection,
        _ => {}
    }
    match state.get(0..2).unwrap_or("") {
        "08" => Kind::Connection,
        "23" => Kind::Constraint,
        "42" => Kind::Syntax,
        "22" => Kind::Data,
        "28" => Kind::Permission,
        "40" => Kind::Serialization,
        "0A" => Kind::Unsupported,
        "25" => Kind::Permission,
        "70" => Kind::Cancelled,
        _ => Kind::Unexpected,
    }
}

/// A short, value-free description of well-known error numbers.
fn describe(number: u16) -> &'static str {
    match number {
        1044 | 1045 | 1698 => "access denied",
        1142 | 1143 | 1227 | 1370 => "privilege missing",
        1048 => "column cannot be null",
        1049 => "unknown database",
        1050 => "table already exists",
        1054 => "unknown column",
        1062 | 1022 | 1586 => "duplicate key",
        1064 => "syntax error",
        1146 => "table does not exist",
        1205 => "lock wait timeout",
        1213 => "deadlock",
        1264 | 1690 => "value out of range",
        1292 | 1366 => "incorrect value",
        1317 => "query interrupted",
        1364 => "field has no default value",
        1406 => "data too long",
        1451 | 1452 | 1216 | 1217 => "foreign key constraint",
        1792 => "read-only transaction",
        3024 => "maximum statement execution time exceeded",
        3140 => "invalid JSON",
        3819 => "check constraint",
        1040 => "too many connections",
        1203 => "too many connections for this user",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_errors_map_to_portable_kinds() {
        assert_eq!(server_kind(1062, "23000"), Kind::Constraint);
        assert_eq!(server_kind(1064, "42000"), Kind::Syntax);
        assert_eq!(server_kind(1146, "42S02"), Kind::Syntax);
        assert_eq!(server_kind(1142, "42000"), Kind::Permission);
        assert_eq!(server_kind(1045, "28000"), Kind::Permission);
        assert_eq!(server_kind(1213, "40001"), Kind::Deadlock);
        assert_eq!(server_kind(1205, "HY000"), Kind::Busy);
        assert_eq!(server_kind(1317, "70100"), Kind::Cancelled);
        assert_eq!(server_kind(3024, "HY000"), Kind::Timeout);
        assert_eq!(server_kind(1406, "22001"), Kind::Data);
        assert_eq!(server_kind(1040, "08004"), Kind::Resource);
        assert_eq!(server_kind(9999, "40001"), Kind::Serialization);
        assert_eq!(server_kind(9999, "HY000"), Kind::Unexpected);
        assert_eq!(server_kind(9999, "0A000"), Kind::Unsupported);
    }

    #[test]
    fn server_messages_name_the_number_and_never_carry_server_text() {
        let failure = Failure::server(1062, "23000", Operation::Executing);
        assert_eq!(failure.code, "23000");
        assert_eq!(failure.number, 1062);
        assert_eq!(failure.message, "MySQL rejected the operation (error 1062: duplicate key)");
        let odd = Failure::server(4242, "", Operation::Executing);
        assert_eq!(odd.code, "HY000");
        assert_eq!(odd.message, "MySQL rejected the operation (error 4242)");
    }

    #[test]
    fn broken_connections_are_recognised() {
        assert!(Failure::new(Kind::Connection, Operation::Executing, "MYSQL_IO", "x").breaks_connection());
        assert!(Failure::server(2013, "HY000", Operation::Executing).breaks_connection());
        assert!(!Failure::server(1062, "23000", Operation::Executing).breaks_connection());
        assert!(!Failure::server(1317, "70100", Operation::Executing).breaks_connection());
    }
}
