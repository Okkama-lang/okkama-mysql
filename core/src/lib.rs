//! The MySQL side of okkama-mysql: sessions over mysql_async with bounded
//! interruption, prepared statements, streamed cursors, value decoding and
//! failure mapping. The Okkama SDK glue lives in the `native` crate; this
//! crate does not depend on it, so it builds and tests on its own.
pub mod config;
pub mod failure;
pub mod op;
pub mod runtime;
pub mod session;
pub mod value;

pub use config::{Config, Tls};
pub use failure::{Failure, Kind, Operation};
pub use op::Op;
pub use session::{Cursor, Execution, Isolation, Prepared, Session};
pub use value::{Cell, Class, ColumnInfo, Param};
