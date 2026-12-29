//! PostgreSQL (sqlx) driver adapter.

use super::error::{DbError, DbErrorKind};
use super::pool::{Pool, PoolConfig, PoolFactory};
use super::sqlx_common::{SqlxBind, classify_sqlx_error};
use super::value::{DbValue, bytes_to_json_string, float_to_json, insert_own_property, int_to_json};
use async_trait::async_trait;
use serde_json::{Map, Value as JsonValue};
use sqlx::Column;
use sqlx::Connection as SqlxConnection;
use sqlx::Row;
use sqlx::TypeInfo;
use sqlx::postgres::{PgConnection, PgConnectOptions, PgRow};
use std::sync::Arc;

pub(crate) const POSTGRES_READ_ONLY_SQL: &str =
    "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";

pub(crate) struct PgConn {
    pub(crate) connection: PgConnection,
}

pub(crate) struct PgFactory {
    dsn: String,
    read_only_pool: bool,
}

#[async_trait]
impl PoolFactory for PgFactory {
    type Conn = PgConn;

    async fn create(&self) -> Result<Self::Conn, DbError> {
        let options: PgConnectOptions = self
            .dsn
            .parse()
            .map_err(|_| DbError::from(DbErrorKind::InvalidConfig))?;
        let mut connection = PgConnection::connect_with(&options)
            .await
            .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        if self.read_only_pool {
            sqlx::query::<sqlx::Postgres>(POSTGRES_READ_ONLY_SQL)
                .execute(&mut connection)
                .await
                .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        }
        connection
            .ping()
            .await
            .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        Ok(PgConn { connection })
    }

    fn is_usable(&self, _conn: &Self::Conn) -> bool {
        true
    }
}

pub(crate) fn create_postgres_pool(
    dsn: &str,
    read_only_pool: bool,
    config: PoolConfig,
) -> Arc<Pool<PgFactory>> {
    Arc::new(Pool::new(
        config,
        PgFactory {
            dsn: dsn.to_string(),
            read_only_pool,
        },
    ))
}

fn pg_get<'r, T>(row: &'r PgRow, index: usize) -> Result<Option<T>, DbError>
where
    T: sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get::<Option<T>, _>(index)
        .map_err(|_| DbError::from(DbErrorKind::UnsupportedValue))
}

fn format_offset_datetime(value: time::OffsetDateTime) -> String {
    value
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| value.to_string())
}

fn pg_row_to_json(row: &PgRow) -> Result<Map<String, JsonValue>, DbError> {
    let mut map = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        let name = column.name().to_string();
        let type_name = column.type_info().name().to_ascii_uppercase();
        let value = match type_name.as_str() {
            "BOOL" => pg_get::<bool>(row, index)?.map_or(JsonValue::Null, JsonValue::Bool),
            "INT2" => pg_get::<i16>(row, index)?
                .map_or(JsonValue::Null, |v| int_to_json(i64::from(v))),
            "INT4" => pg_get::<i32>(row, index)?
                .map_or(JsonValue::Null, |v| int_to_json(i64::from(v))),
            "INT8" => pg_get::<i64>(row, index)?.map_or(JsonValue::Null, int_to_json),
            "OID" => pg_get::<i64>(row, index)?.map_or(JsonValue::Null, int_to_json),
            "FLOAT4" => pg_get::<f32>(row, index)?
                .map_or(JsonValue::Null, |v| float_to_json(f64::from(v))),
            "FLOAT8" => pg_get::<f64>(row, index)?.map_or(JsonValue::Null, float_to_json),
            "NUMERIC" => match row.try_get::<Option<String>, _>(index) {
                Ok(Some(value)) => JsonValue::String(value),
                Ok(None) => JsonValue::Null,
                Err(_) => match row.try_get::<Option<f64>, _>(index) {
                    Ok(Some(value)) => float_to_json(value),
                    Ok(None) => JsonValue::Null,
                    Err(_) => return Err(DbErrorKind::UnsupportedValue.into()),
                },
            },
            "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "CHAR" | "UNKNOWN" => {
                pg_get::<String>(row, index)?.map_or(JsonValue::Null, JsonValue::String)
            }
            "BYTEA" => pg_get::<Vec<u8>>(row, index)?
                .map_or(JsonValue::Null, |v| bytes_to_json_string(&v)),
            "JSON" | "JSONB" => pg_get::<sqlx::types::Json<JsonValue>>(row, index)?
                .map_or(JsonValue::Null, |v| v.0),
            "DATE" => pg_get::<time::Date>(row, index)?
                .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
            "TIME" => pg_get::<time::Time>(row, index)?
                .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
            "TIMETZ" => pg_get::<sqlx::postgres::types::PgTimeTz<time::Time, time::UtcOffset>>(
                row, index,
            )?
            .map_or(JsonValue::Null, |v| {
                JsonValue::String(format!("{}{}", v.time, v.offset))
            }),
            "TIMESTAMP" => pg_get::<time::PrimitiveDateTime>(row, index)?
                .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
            "TIMESTAMPTZ" => pg_get::<time::OffsetDateTime>(row, index)?.map_or(
                JsonValue::Null,
                |v| JsonValue::String(format_offset_datetime(v)),
            ),
            _ => return Err(DbErrorKind::UnsupportedValue.into()),
        };
        insert_own_property(&mut map, name, value);
    }
    Ok(map)
}

pub(crate) async fn postgres_query_on(
    conn: &mut PgConnection,
    sql: &str,
    params: &[DbValue],
) -> Result<Vec<Map<String, JsonValue>>, DbError> {
    let mut query = sqlx::query::<sqlx::Postgres>(sqlx::AssertSqlSafe(sql));
    for param in params.iter().map(SqlxBind::from) {
        query = match param {
            SqlxBind::Null => query.bind(Option::<String>::None),
            SqlxBind::Bool(value) => query.bind(value),
            SqlxBind::Int(value) => query.bind(value),
            SqlxBind::Float(value) => query.bind(value),
            SqlxBind::Text(value) => query.bind(value),
        };
    }
    let rows = query
        .fetch_all(&mut *conn)
        .await
        .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
    rows.iter().map(pg_row_to_json).collect()
}

pub(crate) async fn postgres_execute_on(
    conn: &mut PgConnection,
    sql: &str,
    params: &[DbValue],
) -> Result<u64, DbError> {
    let mut query = sqlx::query::<sqlx::Postgres>(sqlx::AssertSqlSafe(sql));
    for param in params.iter().map(SqlxBind::from) {
        query = match param {
            SqlxBind::Null => query.bind(Option::<String>::None),
            SqlxBind::Bool(value) => query.bind(value),
            SqlxBind::Int(value) => query.bind(value),
            SqlxBind::Float(value) => query.bind(value),
            SqlxBind::Text(value) => query.bind(value),
        };
    }
    let result = query
        .execute(&mut *conn)
        .await
        .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
    Ok(result.rows_affected())
}

pub(crate) async fn postgres_query(
    conn: &mut PgConn,
    sql: &str,
    params: &[DbValue],
) -> Result<Vec<Map<String, JsonValue>>, DbError> {
    postgres_query_on(&mut conn.connection, sql, params).await
}

pub(crate) async fn postgres_execute(
    conn: &mut PgConn,
    sql: &str,
    params: &[DbValue],
) -> Result<u64, DbError> {
    postgres_execute_on(&mut conn.connection, sql, params).await
}

pub(crate) async fn postgres_run_insert_batch(
    conn: &mut PgConn,
    statements: &[super::query::SqlStatement],
) -> Result<u64, DbError> {
    let mut transaction = SqlxConnection::begin(&mut conn.connection)
        .await
        .map_err(|err| DbError::from(classify_sqlx_error(&err)))?;
    let result: Result<u64, DbError> = async {
        let mut total = 0u64;
        for statement in statements {
            total +=
                postgres_execute_on(&mut *transaction, &statement.sql, &statement.params).await?;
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
    use crate::db::sqlx_common::classify_sqlx_error;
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
    fn postgres_sql_readonly_constant_and_lazy_pool() {
        assert_eq!(
            POSTGRES_READ_ONLY_SQL,
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY"
        );
        let _lazy = create_postgres_pool("postgres://user:SECRET@localhost/db", true, cfg());
        assert_eq!(
            classify_sqlx_error(&sqlx::Error::Io(std::io::Error::other("SECRET"))),
            DbErrorKind::ConnectionFailed
        );
    }

    #[tokio::test]
    async fn postgres_invalid_dsn_is_lazy_and_safe() {
        let pool = create_postgres_pool(
            "postgres://user:SECRET@host:notaport/db",
            false,
            cfg(),
        );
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
