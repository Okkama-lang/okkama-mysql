//! Parameters going to MySQL and cells coming back, decoded by column type so
//! that the text protocol (statements without parameters) and the binary
//! protocol (prepared statements) give the same cells.
use crate::failure::{Failure, Kind, Operation};
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::{Column, Value};

/// The binary collation id: BINARY, VARBINARY and BLOB columns carry it.
const BINARY_CHARSET: u16 = 63;

/// One bound parameter.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Null,
    Int(i64),
    UInt(u64),
    Float(f64),
    /// Text, and also decimals and integers beyond 64 bits as their exact
    /// decimal text: MySQL converts a string in numeric context exactly.
    Text(String),
    Bytes(Vec<u8>),
}

impl Param {
    /// An integer of any size: i64, u64, or else its decimal text.
    pub fn integer(value: i128) -> Self {
        if let Ok(small) = i64::try_from(value) {
            Param::Int(small)
        } else if let Ok(large) = u64::try_from(value) {
            Param::UInt(large)
        } else {
            Param::Text(value.to_string())
        }
    }

    pub fn into_value(self) -> Value {
        match self {
            Param::Null => Value::NULL,
            Param::Int(value) => Value::Int(value),
            Param::UInt(value) => Value::UInt(value),
            Param::Float(value) => Value::Double(value),
            Param::Text(value) => Value::Bytes(value.into_bytes()),
            Param::Bytes(value) => Value::Bytes(value),
        }
    }
}

/// One result cell.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    /// Every integer column, signed or unsigned, BIT and YEAR.
    Integer(i128),
    Float(f64),
    /// DECIMAL as the server's exact text.
    Decimal(String),
    Text(String),
    Bytes(Vec<u8>),
    /// DATE, TIME, DATETIME, TIMESTAMP as MySQL's own text format.
    Temporal(String),
}

/// How a column's values decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Integer,
    Float32,
    Float64,
    Decimal,
    Text,
    Bytes,
    Bit,
    Date,
    DateTime,
    Time,
    Null,
}

/// Result column metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    pub original_name: String,
    pub table: String,
    pub original_table: String,
    pub schema: String,
    /// The protocol type code (MYSQL_TYPE_*).
    pub type_code: u8,
    pub flags: u16,
    pub charset: u16,
    pub decimals: u8,
    pub length: u32,
    /// The SQL type name: "bigint unsigned", "varchar", "decimal(20,4)" ...
    pub declaration: String,
    pub class: Class,
}

impl ColumnInfo {
    pub fn new(column: &Column) -> Self {
        let kind = column.column_type();
        let flags = column.flags();
        let charset = column.character_set();
        let binary = charset == BINARY_CHARSET;
        let unsigned = flags.contains(ColumnFlags::UNSIGNED_FLAG);
        use ColumnType::*;
        let (base, class): (String, Class) = match kind {
            MYSQL_TYPE_TINY => ("tinyint".into(), Class::Integer),
            MYSQL_TYPE_SHORT => ("smallint".into(), Class::Integer),
            MYSQL_TYPE_INT24 => ("mediumint".into(), Class::Integer),
            MYSQL_TYPE_LONG => ("int".into(), Class::Integer),
            MYSQL_TYPE_LONGLONG => ("bigint".into(), Class::Integer),
            MYSQL_TYPE_YEAR => ("year".into(), Class::Integer),
            MYSQL_TYPE_BIT => ("bit".into(), Class::Bit),
            MYSQL_TYPE_FLOAT => ("float".into(), Class::Float32),
            MYSQL_TYPE_DOUBLE => ("double".into(), Class::Float64),
            MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL => {
                let scale = column.decimals();
                // column_length counts the digits plus sign and point.
                let length = column.column_length();
                let precision = length
                    .saturating_sub(u32::from(scale > 0))
                    .saturating_sub(u32::from(!unsigned));
                (format!("decimal({precision},{scale})"), Class::Decimal)
            }
            MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => ("date".into(), Class::Date),
            MYSQL_TYPE_TIME | MYSQL_TYPE_TIME2 => ("time".into(), Class::Time),
            MYSQL_TYPE_DATETIME | MYSQL_TYPE_DATETIME2 => ("datetime".into(), Class::DateTime),
            MYSQL_TYPE_TIMESTAMP | MYSQL_TYPE_TIMESTAMP2 => ("timestamp".into(), Class::DateTime),
            MYSQL_TYPE_JSON => ("json".into(), Class::Text),
            MYSQL_TYPE_ENUM => ("enum".into(), Class::Text),
            MYSQL_TYPE_SET => ("set".into(), Class::Text),
            MYSQL_TYPE_GEOMETRY => ("geometry".into(), Class::Bytes),
            MYSQL_TYPE_VECTOR => ("vector".into(), Class::Bytes),
            MYSQL_TYPE_NULL => ("null".into(), Class::Null),
            MYSQL_TYPE_STRING if flags.contains(ColumnFlags::ENUM_FLAG) => ("enum".into(), Class::Text),
            MYSQL_TYPE_STRING if flags.contains(ColumnFlags::SET_FLAG) => ("set".into(), Class::Text),
            MYSQL_TYPE_STRING if binary => ("binary".into(), Class::Bytes),
            MYSQL_TYPE_STRING => ("char".into(), Class::Text),
            MYSQL_TYPE_VARCHAR | MYSQL_TYPE_VAR_STRING if binary => ("varbinary".into(), Class::Bytes),
            MYSQL_TYPE_VARCHAR | MYSQL_TYPE_VAR_STRING => ("varchar".into(), Class::Text),
            MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB if binary => {
                ("blob".into(), Class::Bytes)
            }
            MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB => {
                ("text".into(), Class::Text)
            }
            other if binary => (format!("type{}", other as u8), Class::Bytes),
            other => (format!("type{}", other as u8), Class::Text),
        };
        let declaration = if unsigned && matches!(class, Class::Integer | Class::Decimal | Class::Float32 | Class::Float64)
            && kind != MYSQL_TYPE_YEAR
        {
            format!("{base} unsigned")
        } else {
            base
        };
        Self {
            name: column.name_str().into_owned(),
            original_name: column.org_name_str().into_owned(),
            table: column.table_str().into_owned(),
            original_table: column.org_table_str().into_owned(),
            schema: column.schema_str().into_owned(),
            type_code: kind as u8,
            flags: flags.bits(),
            charset,
            decimals: column.decimals(),
            length: column.column_length(),
            declaration,
            class,
        }
    }

    /// Whether the column may hold NULL.
    pub fn nullable(&self) -> bool {
        self.flags & ColumnFlags::NOT_NULL_FLAG.bits() == 0
    }

    /// Decodes one value of this column.
    pub fn cell(&self, value: Value) -> Result<Cell, Failure> {
        if value == Value::NULL {
            return Ok(Cell::Null);
        }
        let bad = || {
            Failure::new(
                Kind::Data,
                Operation::Fetching,
                "MYSQL_VALUE",
                format!("a {} value could not be decoded", self.declaration),
            )
        };
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|_| bad());
        Ok(match (self.class, value) {
            (Class::Null, _) => Cell::Null,
            (Class::Integer, Value::Int(v)) => Cell::Integer(i128::from(v)),
            (Class::Integer, Value::UInt(v)) => Cell::Integer(i128::from(v)),
            (Class::Integer, Value::Bytes(b)) => Cell::Integer(text(b)?.trim().parse().map_err(|_| bad())?),
            (Class::Bit, Value::Bytes(b)) if b.len() <= 8 => {
                Cell::Integer(b.iter().fold(0i128, |acc, byte| (acc << 8) | i128::from(*byte)))
            }
            (Class::Bit, Value::UInt(v)) => Cell::Integer(i128::from(v)),
            (Class::Bit, Value::Int(v)) => Cell::Integer(i128::from(v)),
            // A FLOAT read as binary f32 shows the same shortest decimal as the text protocol.
            (Class::Float32, Value::Float(v)) => Cell::Float(v.to_string().parse().map_err(|_| bad())?),
            (Class::Float32 | Class::Float64, Value::Double(v)) => Cell::Float(v),
            (Class::Float64, Value::Float(v)) => Cell::Float(f64::from(v)),
            (Class::Float32 | Class::Float64, Value::Bytes(b)) => Cell::Float(text(b)?.parse().map_err(|_| bad())?),
            (Class::Decimal, Value::Bytes(b)) => Cell::Decimal(text(b)?),
            (Class::Decimal, Value::Int(v)) => Cell::Decimal(v.to_string()),
            (Class::Decimal, Value::UInt(v)) => Cell::Decimal(v.to_string()),
            (Class::Text, Value::Bytes(b)) => Cell::Text(text(b)?),
            (Class::Bytes, Value::Bytes(b)) => Cell::Bytes(b),
            (Class::Date | Class::DateTime | Class::Time, Value::Bytes(b)) => Cell::Temporal(text(b)?),
            (Class::Date, Value::Date(y, m, d, ..)) => Cell::Temporal(format!("{y:04}-{m:02}-{d:02}")),
            (Class::DateTime, Value::Date(y, mo, d, h, mi, s, us)) => Cell::Temporal(format!(
                "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}{}",
                fraction(us, self.decimals)
            )),
            (Class::Time, Value::Time(negative, days, h, m, s, us)) => {
                let hours = u64::from(days) * 24 + u64::from(h);
                Cell::Temporal(format!(
                    "{}{hours:02}:{m:02}:{s:02}{}",
                    if negative { "-" } else { "" },
                    fraction(us, self.decimals)
                ))
            }
            // Integers and others under a text-protocol result of an unknown class.
            (_, Value::Int(v)) => Cell::Integer(i128::from(v)),
            (_, Value::UInt(v)) => Cell::Integer(i128::from(v)),
            (_, Value::Double(v)) => Cell::Float(v),
            (_, Value::Float(v)) => Cell::Float(f64::from(v)),
            _ => return Err(bad()),
        })
    }
}

/// ".ffffff" cut to the column's fractional digits; none for 0 (or 31, "not fixed").
fn fraction(micros: u32, decimals: u8) -> String {
    if decimals == 0 || decimals > 6 {
        return String::new();
    }
    let digits = format!("{micros:06}");
    format!(".{}", &digits[..usize::from(decimals)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_choose_the_narrowest_exact_parameter() {
        assert_eq!(Param::integer(-5), Param::Int(-5));
        assert_eq!(Param::integer(i128::from(u64::MAX)), Param::UInt(u64::MAX));
        assert_eq!(Param::integer(i128::from(u64::MAX) + 1), Param::Text("18446744073709551616".into()));
        assert_eq!(Param::integer(i128::from(i64::MIN) - 1), Param::Text("-9223372036854775809".into()));
    }

    #[test]
    fn fractions_follow_the_column_scale() {
        assert_eq!(fraction(123456, 0), "");
        assert_eq!(fraction(123456, 3), ".123");
        assert_eq!(fraction(5, 6), ".000005");
        assert_eq!(fraction(5, 31), "");
    }
}
