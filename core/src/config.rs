//! Connection settings and their mysql_async options.
use mysql_async::{Opts, OptsBuilder, SslOpts};
use std::path::PathBuf;
use std::time::Duration;

/// How the connection is protected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    /// Plain TCP. Passwords then rely on caching_sha2_password's RSA exchange.
    Disabled,
    /// TLS required; the chain must lead to a trusted root, the name is not checked.
    VerifyCa,
    /// TLS required; chain and host name (or IP address) are both checked.
    VerifyIdentity,
}

/// Everything needed to open (and re-open, for KILL QUERY) a connection.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub database: Option<String>,
    pub tls: Tls,
    /// PEM file of the trusted roots; none means the bundled Mozilla roots.
    pub ca_file: Option<PathBuf>,
    /// PEM certificate chain and key for client authentication.
    pub client_identity: Option<(PathBuf, PathBuf)>,
    pub connect_timeout: Duration,
    /// Per statement, measured from its start; none for no limit.
    pub statement_timeout: Option<Duration>,
    /// How long an interrupted statement may take to stop after KILL QUERY
    /// before the connection is dropped instead.
    pub interrupt_grace: Duration,
    /// Bound on close(): QUIT is sent, and the socket dropped after this.
    pub close_timeout: Duration,
    /// Prepared statements kept per connection for statements with parameters.
    pub statement_cache: usize,
}

impl Config {
    /// Defaults: port 3306, no database, TLS verifying identity, 10 s to
    /// connect, no statement limit, 2 s grace and close bound, 64 statements.
    pub fn new(host: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port: 3306,
            user: user.into(),
            password: None,
            database: None,
            tls: Tls::VerifyIdentity,
            ca_file: None,
            client_identity: None,
            connect_timeout: Duration::from_secs(10),
            statement_timeout: None,
            interrupt_grace: Duration::from_secs(2),
            close_timeout: Duration::from_secs(2),
            statement_cache: 64,
        }
    }

    /// mysql_async options. Its own statement cache and pool stay unused: the
    /// adapter keeps statements itself, and Okkama's db/pool owns pooling.
    pub fn opts(&self) -> Opts {
        let ssl = match self.tls {
            Tls::Disabled => None,
            Tls::VerifyCa | Tls::VerifyIdentity => {
                let mut ssl = SslOpts::default();
                if let Some(ca) = &self.ca_file {
                    ssl = ssl.with_root_certs(vec![ca.clone().into()]).with_disable_built_in_roots(true);
                }
                if let Some((chain, key)) = &self.client_identity {
                    ssl = ssl.with_client_identity(Some(mysql_async::ClientIdentity::new(
                        chain.clone().into(),
                        key.clone().into(),
                    )));
                }
                if self.tls == Tls::VerifyCa {
                    ssl = ssl.with_danger_skip_domain_validation(true);
                }
                Some(ssl)
            }
        };
        OptsBuilder::default()
            .ip_or_hostname(self.host.clone())
            .tcp_port(self.port)
            .user(Some(self.user.clone()))
            .pass(self.password.clone())
            .db_name(self.database.clone())
            .ssl_opts(ssl)
            .prefer_socket(false)
            .stmt_cache_size(0)
            .tcp_nodelay(true)
            .tcp_keepalive(Some(Duration::from_secs(60)))
            .enable_cleartext_plugin(false)
            .into()
    }
}
