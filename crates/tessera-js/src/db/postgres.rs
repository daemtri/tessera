//! PostgreSQL (sqlx) driver adapter.

use super::error::{DbError, DbErrorKind};
use super::pool::{Pool, PoolConfig, PoolFactory};
use super::sqlx_common::{SqlxBind, classify_sqlx_error, decimal_to_json};
use super::value::{DbValue, bytes_to_json_string, float_to_json, insert_own_property, int_to_json};
use async_trait::async_trait;
use bigdecimal::BigDecimal;
use serde_json::{Map, Value as JsonValue};
use sqlx::Column;
use sqlx::Connection as SqlxConnection;
use sqlx::Row;
use sqlx::TypeInfo;
use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::postgres::types::Oid;
use sqlx::postgres::{
    PgArgumentBuffer, PgConnection, PgConnectOptions, PgRow, PgTypeInfo,
};
use std::sync::Arc;

pub(crate) const POSTGRES_READ_ONLY_SQL: &str =
    "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";

fn read_only_init_sql(read_only_pool: bool) -> Option<&'static str> {
    read_only_pool.then_some(POSTGRES_READ_ONLY_SQL)
}

/// A PostgreSQL NULL bind without a concrete parameter type.
///
/// OID 0 tells the server to infer the parameter type from context (for
/// example, the column type in an INSERT/UPDATE), which makes NULL work for
/// non-text columns such as integers, booleans and timestamps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PgNull;

impl sqlx::Type<sqlx::Postgres> for PgNull {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_oid(Oid(0))
    }
}

impl<'q> sqlx::Encode<'q, sqlx::Postgres> for PgNull {
    fn encode_by_ref(&self, _buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        Ok(IsNull::Yes)
    }
}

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
        if let Some(sql) = read_only_init_sql(self.read_only_pool) {
            sqlx::query::<sqlx::Postgres>(sqlx::AssertSqlSafe(sql))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PgColumnKind {
    Bool,
    Int2,
    Int4,
    Int8,
    Oid,
    Float4,
    Float8,
    Numeric,
    Text,
    Bytea,
    Json,
    Date,
    Time,
    TimeTz,
    Timestamp,
    Timestamptz,
}

fn pg_column_kind(type_name: &str) -> Option<PgColumnKind> {
    match type_name {
        "BOOL" => Some(PgColumnKind::Bool),
        "INT2" => Some(PgColumnKind::Int2),
        "INT4" => Some(PgColumnKind::Int4),
        "INT8" => Some(PgColumnKind::Int8),
        "OID" => Some(PgColumnKind::Oid),
        "FLOAT4" => Some(PgColumnKind::Float4),
        "FLOAT8" => Some(PgColumnKind::Float8),
        "NUMERIC" => Some(PgColumnKind::Numeric),
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "CHAR" | "UNKNOWN" => {
            Some(PgColumnKind::Text)
        }
        "BYTEA" => Some(PgColumnKind::Bytea),
        "JSON" | "JSONB" => Some(PgColumnKind::Json),
        "DATE" => Some(PgColumnKind::Date),
        "TIME" => Some(PgColumnKind::Time),
        "TIMETZ" => Some(PgColumnKind::TimeTz),
        "TIMESTAMP" => Some(PgColumnKind::Timestamp),
        "TIMESTAMPTZ" => Some(PgColumnKind::Timestamptz),
        _ => None,
    }
}

fn pg_numeric_json(row: &PgRow, index: usize) -> Result<JsonValue, DbError> {
    match row.try_get::<Option<BigDecimal>, _>(index) {
        Ok(Some(value)) => Ok(decimal_to_json(value)),
        Ok(None) => Ok(JsonValue::Null),
        Err(_) => Err(DbErrorKind::UnsupportedValue.into()),
    }
}

fn pg_row_to_json(row: &PgRow) -> Result<Map<String, JsonValue>, DbError> {
    let mut map = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        let name = column.name().to_string();
        let type_name = column.type_info().name().to_ascii_uppercase();
        let Some(kind) = pg_column_kind(&type_name) else {
            return Err(DbErrorKind::UnsupportedValue.into());
        };
        let value = match kind {
            PgColumnKind::Bool => pg_get::<bool>(row, index)?.map_or(JsonValue::Null, JsonValue::Bool),
            PgColumnKind::Int2 => pg_get::<i16>(row, index)?
                .map_or(JsonValue::Null, |v| int_to_json(i64::from(v))),
            PgColumnKind::Int4 => pg_get::<i32>(row, index)?
                .map_or(JsonValue::Null, |v| int_to_json(i64::from(v))),
            PgColumnKind::Int8 => pg_get::<i64>(row, index)?.map_or(JsonValue::Null, int_to_json),
            PgColumnKind::Oid => pg_get::<i64>(row, index)?.map_or(JsonValue::Null, int_to_json),
            PgColumnKind::Float4 => pg_get::<f32>(row, index)?
                .map_or(JsonValue::Null, |v| float_to_json(f64::from(v))),
            PgColumnKind::Float8 => pg_get::<f64>(row, index)?.map_or(JsonValue::Null, float_to_json),
            PgColumnKind::Numeric => pg_numeric_json(row, index)?,
            PgColumnKind::Text => {
                pg_get::<String>(row, index)?.map_or(JsonValue::Null, JsonValue::String)
            }
            PgColumnKind::Bytea => pg_get::<Vec<u8>>(row, index)?
                .map_or(JsonValue::Null, |v| bytes_to_json_string(&v)),
            PgColumnKind::Json => pg_get::<sqlx::types::Json<JsonValue>>(row, index)?
                .map_or(JsonValue::Null, |v| v.0),
            PgColumnKind::Date => pg_get::<time::Date>(row, index)?
                .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
            PgColumnKind::Time => pg_get::<time::Time>(row, index)?
                .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
            PgColumnKind::TimeTz => pg_get::<sqlx::postgres::types::PgTimeTz<time::Time, time::UtcOffset>>(
                row, index,
            )?
            .map_or(JsonValue::Null, |v| {
                JsonValue::String(format!("{}{}", v.time, v.offset))
            }),
            PgColumnKind::Timestamp => pg_get::<time::PrimitiveDateTime>(row, index)?
                .map_or(JsonValue::Null, |v| JsonValue::String(v.to_string())),
            PgColumnKind::Timestamptz => pg_get::<time::OffsetDateTime>(row, index)?.map_or(
                JsonValue::Null,
                |v| JsonValue::String(format_offset_datetime(v)),
            ),
        };
        insert_own_property(&mut map, name, value);
    }
    Ok(map)
}

fn build_postgres_query<'q>(
    sql: &'q str,
    params: &'q [DbValue],
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    let mut query = sqlx::query::<sqlx::Postgres>(sqlx::AssertSqlSafe(sql));
    for param in params.iter().map(SqlxBind::from) {
        query = match param {
            SqlxBind::Null => query.bind(PgNull),
            SqlxBind::Bool(value) => query.bind(value),
            SqlxBind::Int(value) => query.bind(value),
            SqlxBind::Float(value) => query.bind(value),
            SqlxBind::Text(value) => query.bind(value),
        };
    }
    query
}

pub(crate) async fn postgres_query_on(
    conn: &mut PgConnection,
    sql: &str,
    params: &[DbValue],
) -> Result<Vec<Map<String, JsonValue>>, DbError> {
    let rows = build_postgres_query(sql, params)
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
    let result = build_postgres_query(sql, params)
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
    use crate::db::sqlx_common::{classify_sqlx_error, decimal_to_json};
    use bigdecimal::BigDecimal;
    use serde_json::json;
    use sqlx::postgres::types::Oid;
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

    #[test]
    fn postgres_column_kind_maps_documented_types() {
        assert_eq!(pg_column_kind("BOOL"), Some(PgColumnKind::Bool));
        assert_eq!(pg_column_kind("INT2"), Some(PgColumnKind::Int2));
        assert_eq!(pg_column_kind("INT4"), Some(PgColumnKind::Int4));
        assert_eq!(pg_column_kind("INT8"), Some(PgColumnKind::Int8));
        assert_eq!(pg_column_kind("OID"), Some(PgColumnKind::Oid));
        assert_eq!(pg_column_kind("FLOAT4"), Some(PgColumnKind::Float4));
        assert_eq!(pg_column_kind("FLOAT8"), Some(PgColumnKind::Float8));
        assert_eq!(pg_column_kind("NUMERIC"), Some(PgColumnKind::Numeric));
        for name in ["TEXT", "VARCHAR", "BPCHAR", "NAME", "CHAR", "UNKNOWN"] {
            assert_eq!(pg_column_kind(name), Some(PgColumnKind::Text), "{name}");
        }
        assert_eq!(pg_column_kind("BYTEA"), Some(PgColumnKind::Bytea));
        for name in ["JSON", "JSONB"] {
            assert_eq!(pg_column_kind(name), Some(PgColumnKind::Json), "{name}");
        }
        assert_eq!(pg_column_kind("DATE"), Some(PgColumnKind::Date));
        assert_eq!(pg_column_kind("TIME"), Some(PgColumnKind::Time));
        assert_eq!(pg_column_kind("TIMETZ"), Some(PgColumnKind::TimeTz));
        assert_eq!(pg_column_kind("TIMESTAMP"), Some(PgColumnKind::Timestamp));
        assert_eq!(
            pg_column_kind("TIMESTAMPTZ"),
            Some(PgColumnKind::Timestamptz)
        );
        assert_eq!(pg_column_kind("UUID"), None);
    }

    #[test]
    fn postgres_null_binds_as_unspecified_and_decimal_decodes_bigdecimal() {
        let null_info = <PgNull as SqlxType<sqlx::Postgres>>::type_info();
        assert_eq!(null_info.oid(), Some(Oid(0)));
        let legacy_text_info = <Option<String> as SqlxType<sqlx::Postgres>>::type_info();
        assert_eq!(legacy_text_info.oid(), Some(Oid(25)));
        let numeric_info = <BigDecimal as SqlxType<sqlx::Postgres>>::type_info();
        assert!(<BigDecimal as SqlxType<sqlx::Postgres>>::compatible(&numeric_info));
        assert!(!<String as SqlxType<sqlx::Postgres>>::compatible(&numeric_info));
        assert_eq!(
            decimal_to_json("123.4500".parse::<BigDecimal>().unwrap()),
            json!("123.4500")
        );
    }

    #[test]
    fn postgres_query_builder_preserves_sql_and_positional_binds() {
        let sql = "SELECT $1, $2, $3, $4, $5";
        let params = [
            DbValue::Null,
            DbValue::Bool(true),
            DbValue::Int(7),
            DbValue::Float(1.5),
            DbValue::Text("x".into()),
        ];
        let mut query = build_postgres_query(sql, &params);
        let arguments = query.take_arguments().unwrap().unwrap();
        assert_eq!(arguments.len(), 5);
        assert_eq!(query.sql().as_str(), sql);
    }

    #[test]
    fn postgres_read_only_pool_selects_session_sql() {
        assert_eq!(
            read_only_init_sql(true),
            Some("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY")
        );
        assert_eq!(read_only_init_sql(false), None);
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
