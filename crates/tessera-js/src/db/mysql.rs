//! MySQL (sqlx) driver adapter.

use super::error::{DbError, DbErrorKind};
use super::pool::{Pool, PoolConfig, PoolFactory};
use super::sqlx_common::{SqlxBind, classify_sqlx_error, decimal_to_json};
use super::value::{DbValue, bytes_to_json_string, float_to_json, insert_own_property, int_to_json, u64_to_json};
use async_trait::async_trait;
use bigdecimal::BigDecimal;
use serde_json::{Map, Value as JsonValue};
use sqlx::Column;
use sqlx::Connection as SqlxConnection;
use sqlx::Row;
use sqlx::TypeInfo;
use sqlx::mysql::{MySqlConnection, MySqlConnectOptions, MySqlRow};
use std::sync::Arc;

pub(crate) const MYSQL_READ_ONLY_SQL: &str = "SET SESSION TRANSACTION READ ONLY";

fn read_only_init_sql(read_only_pool: bool) -> Option<&'static str> {
    read_only_pool.then_some(MYSQL_READ_ONLY_SQL)
}

pub(crate) struct MySqlConn {
    pub(crate) connection: MySqlConnection,
}

pub(crate) struct MySqlFactory {
    dsn: String,
    read_only_pool: bool,
}

#[async_trait]
impl PoolFactory for MySqlFactory {
    type Conn = MySqlConn;

    async fn create(&self) -> Result<Self::Conn, DbError> {
        let options: MySqlConnectOptions = self
            .dsn
            .parse()
            .map_err(|_| DbError::from(DbErrorKind::InvalidConfig))?;
        let mut connection = MySqlConnection::connect_with(&options)
            .await
            .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        if let Some(sql) = read_only_init_sql(self.read_only_pool) {
            sqlx::query::<sqlx::MySql>(sqlx::AssertSqlSafe(sql))
                .execute(&mut connection)
                .await
                .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        }
        connection
            .ping()
            .await
            .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        Ok(MySqlConn { connection })
    }

    fn is_usable(&self, _conn: &Self::Conn) -> bool {
        true
    }
}

pub(crate) fn create_mysql_pool(
    dsn: &str,
    read_only_pool: bool,
    config: PoolConfig,
) -> Arc<Pool<MySqlFactory>> {
    Arc::new(Pool::new(
        config,
        MySqlFactory {
            dsn: dsn.to_string(),
            read_only_pool,
        },
    ))
}

fn mysql_get<'r, T>(row: &'r MySqlRow, index: usize) -> Result<Option<T>, DbError>
where
    T: sqlx::Decode<'r, sqlx::MySql> + sqlx::Type<sqlx::MySql>,
{
    row.try_get::<Option<T>, _>(index)
        .map_err(|_| DbError::from(DbErrorKind::UnsupportedValue))
}

fn mysql_int_json(row: &MySqlRow, index: usize) -> Result<JsonValue, DbError> {
    match row.try_get::<Option<i64>, _>(index) {
        Ok(Some(value)) => Ok(int_to_json(value)),
        Ok(None) => Ok(JsonValue::Null),
        Err(_) => match row.try_get::<Option<u64>, _>(index) {
            Ok(Some(value)) => Ok(u64_to_json(value)),
            Ok(None) => Ok(JsonValue::Null),
            Err(_) => Err(DbErrorKind::UnsupportedValue.into()),
        },
    }
}

fn mysql_decimal_json(row: &MySqlRow, index: usize) -> Result<JsonValue, DbError> {
    match row.try_get::<Option<BigDecimal>, _>(index) {
        Ok(Some(value)) => Ok(decimal_to_json(value)),
        Ok(None) => Ok(JsonValue::Null),
        Err(_) => Err(DbErrorKind::UnsupportedValue.into()),
    }
}

fn mysql_time_value<T>(value: Option<T>, format: impl FnOnce(T) -> String) -> JsonValue {
    value.map_or(JsonValue::Null, |v| JsonValue::String(format(v)))
}

fn format_offset_datetime(value: time::OffsetDateTime) -> String {
    value
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| value.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MySqlColumnKind {
    Bool,
    Int,
    Float,
    Decimal,
    Json,
    Text,
    Bytes,
    Date,
    Time,
    DateTime,
}

fn mysql_column_kind(type_name: &str) -> Option<MySqlColumnKind> {
    match type_name {
        "BOOLEAN" | "BOOL" => Some(MySqlColumnKind::Bool),
        "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "INTEGER" | "BIGINT"
        | "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED"
        | "INT UNSIGNED" | "BIGINT UNSIGNED" => Some(MySqlColumnKind::Int),
        "FLOAT" | "DOUBLE" => Some(MySqlColumnKind::Float),
        "DECIMAL" | "NUMERIC" | "NEWDECIMAL" => Some(MySqlColumnKind::Decimal),
        "JSON" => Some(MySqlColumnKind::Json),
        "CHAR" | "VARCHAR" | "TEXT" | "TINYTEXT" | "MEDIUMTEXT" | "LONGTEXT" | "ENUM"
        | "SET" => Some(MySqlColumnKind::Text),
        "BINARY" | "VARBINARY" | "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" => {
            Some(MySqlColumnKind::Bytes)
        }
        "DATE" => Some(MySqlColumnKind::Date),
        "TIME" => Some(MySqlColumnKind::Time),
        "DATETIME" | "TIMESTAMP" => Some(MySqlColumnKind::DateTime),
        _ => None,
    }
}

fn mysql_row_to_json(row: &MySqlRow) -> Result<Map<String, JsonValue>, DbError> {
    let mut map = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        let name = column.name().to_string();
        let type_name = column.type_info().name().to_ascii_uppercase();
        let Some(kind) = mysql_column_kind(&type_name) else {
            return Err(DbErrorKind::UnsupportedValue.into());
        };
        let value = match kind {
            MySqlColumnKind::Bool => {
                mysql_get::<bool>(row, index)?.map_or(JsonValue::Null, JsonValue::Bool)
            }
            MySqlColumnKind::Int => mysql_int_json(row, index)?,
            MySqlColumnKind::Float => {
                mysql_get::<f64>(row, index)?.map_or(JsonValue::Null, float_to_json)
            }
            MySqlColumnKind::Decimal => mysql_decimal_json(row, index)?,
            MySqlColumnKind::Json => mysql_get::<sqlx::types::Json<JsonValue>>(row, index)?
                .map_or(JsonValue::Null, |v| v.0),
            MySqlColumnKind::Text => mysql_get::<String>(row, index)?
                .map_or(JsonValue::Null, JsonValue::String),
            MySqlColumnKind::Bytes => mysql_get::<Vec<u8>>(row, index)?
                .map_or(JsonValue::Null, |v| bytes_to_json_string(&v)),
            MySqlColumnKind::Date => {
                mysql_time_value(mysql_get::<time::Date>(row, index)?, |v| v.to_string())
            }
            MySqlColumnKind::Time => {
                mysql_time_value(mysql_get::<time::Time>(row, index)?, |v| v.to_string())
            }
            MySqlColumnKind::DateTime => match mysql_get::<time::PrimitiveDateTime>(row, index) {
                Ok(value) => mysql_time_value(value, |v| format_offset_datetime(v.assume_utc())),
                Err(_) => mysql_time_value(
                    mysql_get::<time::OffsetDateTime>(row, index)?,
                    format_offset_datetime,
                ),
            },
        };
        insert_own_property(&mut map, name, value);
    }
    Ok(map)
}

fn build_mysql_query<'q>(
    sql: &'q str,
    params: &'q [DbValue],
) -> sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments> {
    let mut query = sqlx::query::<sqlx::MySql>(sqlx::AssertSqlSafe(sql));
    for param in params.iter().map(SqlxBind::from) {
        query = match param {
            SqlxBind::Null => query.bind(Option::<String>::None),
            SqlxBind::Bool(value) => query.bind(value),
            SqlxBind::Int(value) => query.bind(value),
            SqlxBind::Float(value) => query.bind(value),
            SqlxBind::Text(value) => query.bind(value),
        };
    }
    query
}

pub(crate) async fn mysql_query_on(
    conn: &mut MySqlConnection,
    sql: &str,
    params: &[DbValue],
) -> Result<Vec<Map<String, JsonValue>>, DbError> {
    let rows = build_mysql_query(sql, params)
        .fetch_all(&mut *conn)
        .await
        .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
    rows.iter().map(mysql_row_to_json).collect()
}

pub(crate) async fn mysql_execute_on(
    conn: &mut MySqlConnection,
    sql: &str,
    params: &[DbValue],
) -> Result<u64, DbError> {
    let result = build_mysql_query(sql, params)
        .execute(&mut *conn)
        .await
        .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
    Ok(result.rows_affected())
}

pub(crate) async fn mysql_query(
    conn: &mut MySqlConn,
    sql: &str,
    params: &[DbValue],
) -> Result<Vec<Map<String, JsonValue>>, DbError> {
    mysql_query_on(&mut conn.connection, sql, params).await
}

pub(crate) async fn mysql_execute(
    conn: &mut MySqlConn,
    sql: &str,
    params: &[DbValue],
) -> Result<u64, DbError> {
    mysql_execute_on(&mut conn.connection, sql, params).await
}

pub(crate) async fn mysql_run_insert_batch(
    conn: &mut MySqlConn,
    statements: &[super::query::SqlStatement],
) -> Result<u64, DbError> {
    let mut transaction = SqlxConnection::begin(&mut conn.connection)
        .await
        .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
    let result: Result<u64, DbError> = async {
        let mut total = 0u64;
        for statement in statements {
            total +=
                mysql_execute_on(&mut *transaction, &statement.sql, &statement.params).await?;
        }
        Ok(total)
    }
    .await;
    match result {
        Ok(total) => {
            transaction
                .commit()
                .await
                .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
            Ok(total)
        }
        Err(err) => {
            let _ = transaction.rollback().await;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::error::DbErrorKind;
    use crate::db::pool::PoolConfig;
    use crate::db::sqlx_common::{SqlxBind, classify_sqlx_error, decimal_to_json};
    use crate::db::value::DbValue;
    use bigdecimal::BigDecimal;
    use serde_json::json;
    use sqlx::{Arguments, Execute, Type as SqlxType};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn cfg() -> PoolConfig {
        PoolConfig {
            max_open: 2,
            max_idle: 1,
            max_lifetime: Duration::from_secs(60),
            max_idle_time: Duration::from_secs(60),
        }
    }

    #[test]
    fn mysql_sql_error_mapping_and_bind_helpers() {
        assert_eq!(MYSQL_READ_ONLY_SQL, "SET SESSION TRANSACTION READ ONLY");
        assert_eq!(SqlxBind::from(&DbValue::Null), SqlxBind::Null);
        assert_eq!(SqlxBind::from(&DbValue::Bool(true)), SqlxBind::Bool(true));
        assert_eq!(SqlxBind::from(&DbValue::Int(7)), SqlxBind::Int(7));
        assert_eq!(SqlxBind::from(&DbValue::Float(1.5)), SqlxBind::Float(1.5));
        assert_eq!(
            SqlxBind::from(&DbValue::Text("x".into())),
            SqlxBind::Text("x".into())
        );

        let err = sqlx::Error::Io(std::io::Error::other("SECRET_DSN"));
        let kind = classify_sqlx_error(&err);
        assert_eq!(kind, DbErrorKind::ConnectionFailed);
        assert!(!kind.message().contains("SECRET_DSN"));
        assert_eq!(
            classify_sqlx_error(&sqlx::Error::Protocol("readonly SECRET".into())),
            DbErrorKind::ReadOnlyWrite
        );
        assert_eq!(
            classify_sqlx_error(&sqlx::Error::Protocol("duplicate SECRET".into())),
            DbErrorKind::ConstraintViolation
        );
        assert_eq!(
            classify_sqlx_error(&sqlx::Error::Protocol("boom SECRET".into())),
            DbErrorKind::OperationFailed
        );

        let _lazy = create_mysql_pool("mysql://user:SECRET@localhost/db", false, cfg());
    }

    #[test]
    fn mysql_column_kind_maps_documented_types() {
        for name in ["BOOLEAN", "BOOL"] {
            assert_eq!(mysql_column_kind(name), Some(MySqlColumnKind::Bool));
        }
        for name in [
            "TINYINT",
            "SMALLINT",
            "MEDIUMINT",
            "INT",
            "INTEGER",
            "BIGINT",
            "TINYINT UNSIGNED",
            "SMALLINT UNSIGNED",
            "MEDIUMINT UNSIGNED",
            "INT UNSIGNED",
            "BIGINT UNSIGNED",
        ] {
            assert_eq!(mysql_column_kind(name), Some(MySqlColumnKind::Int), "{name}");
        }
        for name in ["FLOAT", "DOUBLE"] {
            assert_eq!(mysql_column_kind(name), Some(MySqlColumnKind::Float));
        }
        for name in ["DECIMAL", "NUMERIC", "NEWDECIMAL"] {
            assert_eq!(
                mysql_column_kind(name),
                Some(MySqlColumnKind::Decimal),
                "{name}"
            );
        }
        assert_eq!(mysql_column_kind("JSON"), Some(MySqlColumnKind::Json));
        for name in [
            "CHAR", "VARCHAR", "TEXT", "TINYTEXT", "MEDIUMTEXT", "LONGTEXT", "ENUM", "SET",
        ] {
            assert_eq!(mysql_column_kind(name), Some(MySqlColumnKind::Text), "{name}");
        }
        for name in [
            "BINARY",
            "VARBINARY",
            "BLOB",
            "TINYBLOB",
            "MEDIUMBLOB",
            "LONGBLOB",
        ] {
            assert_eq!(mysql_column_kind(name), Some(MySqlColumnKind::Bytes), "{name}");
        }
        assert_eq!(mysql_column_kind("DATE"), Some(MySqlColumnKind::Date));
        assert_eq!(mysql_column_kind("TIME"), Some(MySqlColumnKind::Time));
        for name in ["DATETIME", "TIMESTAMP"] {
            assert_eq!(
                mysql_column_kind(name),
                Some(MySqlColumnKind::DateTime),
                "{name}"
            );
        }
        assert_eq!(mysql_column_kind("UNKNOWN"), None);
    }

    #[test]
    fn mysql_decimal_uses_bigdecimal_plain_format() {
        let info = <BigDecimal as SqlxType<sqlx::MySql>>::type_info();
        assert!(<BigDecimal as SqlxType<sqlx::MySql>>::compatible(&info));
        assert!(!<String as SqlxType<sqlx::MySql>>::compatible(&info));
        assert_eq!(
            decimal_to_json("123.4500".parse::<BigDecimal>().unwrap()),
            json!("123.4500")
        );
        assert_eq!(
            decimal_to_json("0.0000001".parse::<BigDecimal>().unwrap()),
            json!("0.0000001")
        );
    }

    #[test]
    fn mysql_query_builder_preserves_sql_and_positional_binds() {
        let sql = "SELECT ? AS a, ? AS b, ? AS c, ? AS d, ? AS e";
        let params = [
            DbValue::Null,
            DbValue::Bool(true),
            DbValue::Int(7),
            DbValue::Float(1.5),
            DbValue::Text("x".into()),
        ];
        let mut query = build_mysql_query(sql, &params);
        let arguments = query.take_arguments().unwrap().unwrap();
        assert_eq!(arguments.len(), 5);
        assert_eq!(query.sql().as_str(), sql);
    }

    #[test]
    fn mysql_read_only_pool_selects_session_sql() {
        assert_eq!(
            read_only_init_sql(true),
            Some("SET SESSION TRANSACTION READ ONLY")
        );
        assert_eq!(read_only_init_sql(false), None);
    }

    #[tokio::test]
    async fn mysql_invalid_dsn_is_lazy_and_safe() {
        let pool = create_mysql_pool("mysql://user:SECRET@host:notaport/db", false, cfg());
        let err = pool
            .acquire(&CancellationToken::new())
            .await
            .err()
            .expect("invalid dsn fails");
        assert_eq!(err.kind, DbErrorKind::InvalidConfig);
        assert!(!err.message().contains("SECRET"));
        assert!(!err.message().contains("notaport"));
    }
}
