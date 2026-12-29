//! SQLite (Turso) driver, DSN parsing, and connection pooling helpers.

use super::error::{DbError, DbErrorKind};
use super::pool::{Pool, PoolConfig, PoolFactory};
use super::value::{DbValue, bytes_to_json_string, float_to_json, insert_own_property, int_to_json};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value as JsonValue};
use std::sync::Arc;
use turso::{Builder, Connection, Database, Value as TursoValue};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SqliteDsn {
    pub path: String,
    pub read_only: bool,
    pub pragmas: Vec<(String, String)>,
}

fn decode_component(raw: &str) -> Result<String, DbError> {
    percent_decode_str(raw)
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| DbErrorKind::InvalidConfig.into())
}

fn is_valid_pragma_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_valid_pragma_value(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-')
        })
}

pub(crate) fn parse_sqlite_dsn(dsn: &str) -> Result<SqliteDsn, DbError> {
    let trimmed = dsn.trim();
    if trimmed.is_empty() {
        return Err(DbErrorKind::InvalidConfig.into());
    }
    let without_scheme = trimmed.strip_prefix("file:").unwrap_or(trimmed);
    let (raw_path, query) = match without_scheme.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (without_scheme, None),
    };
    let path = decode_component(raw_path)?;
    if path.trim().is_empty() {
        return Err(DbErrorKind::InvalidConfig.into());
    }
    let mut read_only = false;
    let mut pragmas = Vec::new();
    if let Some(query) = query {
        if query.is_empty() {
            return Err(DbErrorKind::InvalidConfig.into());
        }
        for part in query.split('&') {
            if part.is_empty() {
                return Err(DbErrorKind::InvalidConfig.into());
            }
            let Some((raw_key, raw_value)) = part.split_once('=') else {
                return Err(DbErrorKind::InvalidConfig.into());
            };
            let key = decode_component(raw_key)?;
            let value = decode_component(raw_value)?;
            match key.as_str() {
                "mode" => match value.as_str() {
                    "ro" => read_only = true,
                    "rw" | "rwc" => read_only = false,
                    _ => return Err(DbErrorKind::InvalidConfig.into()),
                },
                "_pragma" => {
                    let Some(open) = value.find('(') else {
                        return Err(DbErrorKind::InvalidConfig.into());
                    };
                    if !value.ends_with(')') || open + 1 >= value.len() {
                        return Err(DbErrorKind::InvalidConfig.into());
                    }
                    let name = &value[..open];
                    let inner = &value[open + 1..value.len() - 1];
                    if !is_valid_pragma_name(name) || !is_valid_pragma_value(inner) {
                        return Err(DbErrorKind::InvalidConfig.into());
                    }
                    pragmas.push((name.to_string(), inner.to_string()));
                }
                _ => return Err(DbErrorKind::InvalidConfig.into()),
            }
        }
    }
    Ok(SqliteDsn {
        path,
        read_only,
        pragmas,
    })
}

pub(crate) struct SqliteConn {
    pub(crate) connection: Connection,
}

pub(crate) struct SqliteFactory {
    dsn: String,
    read_only_pool: bool,
    database: tokio::sync::OnceCell<Arc<Database>>,
}

async fn drain_pragma(conn: &Connection, sql: &str) -> Result<(), DbError> {
    let mut rows = conn
        .query(sql, ())
        .await
        .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
    while rows
        .next()
        .await
        .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?
        .is_some()
    {}
    Ok(())
}

#[async_trait]
impl PoolFactory for SqliteFactory {
    type Conn = SqliteConn;

    async fn create(&self) -> Result<Self::Conn, DbError> {
        let parsed = parse_sqlite_dsn(&self.dsn)?;
        let database = self
            .database
            .get_or_try_init(|| async {
                let parsed = parse_sqlite_dsn(&self.dsn)?;
                let mut builder = Builder::new_local(&parsed.path);
                if parsed.read_only || self.read_only_pool {
                    builder = builder.read_only(true);
                }
                builder
                    .build()
                    .await
                    .map(Arc::new)
                    .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))
            })
            .await?
            .clone();
        let connection = database
            .connect()
            .map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?;
        for (name, value) in &parsed.pragmas {
            let sql = format!("PRAGMA {name} = {value}");
            drain_pragma(&connection, &sql).await?;
        }
        if self.read_only_pool {
            drain_pragma(&connection, "PRAGMA query_only = 1").await?;
        }
        Ok(SqliteConn { connection })
    }

    fn is_usable(&self, _conn: &Self::Conn) -> bool {
        true
    }
}

pub(crate) fn create_sqlite_pool(
    dsn: &str,
    read_only_pool: bool,
    config: PoolConfig,
) -> Arc<Pool<SqliteFactory>> {
    Arc::new(Pool::new(
        config,
        SqliteFactory {
            dsn: dsn.to_string(),
            read_only_pool,
            database: tokio::sync::OnceCell::new(),
        },
    ))
}

pub(crate) fn map_turso_error(err: turso::Error) -> DbError {
    match err {
        turso::Error::Constraint(_) => DbErrorKind::ConstraintViolation.into(),
        turso::Error::Readonly(_) => DbErrorKind::ReadOnlyWrite.into(),
        turso::Error::Interrupt(_) => DbErrorKind::Canceled.into(),
        other => {
            let text = other.to_string().to_ascii_lowercase();
            if text.contains("readonly")
                || text.contains("read-only")
                || text.contains("read only")
                || text.contains("query_only")
            {
                DbErrorKind::ReadOnlyWrite.into()
            } else {
                DbErrorKind::OperationFailed.into()
            }
        }
    }
}

fn to_turso_value(value: &DbValue) -> TursoValue {
    match value {
        DbValue::Null => TursoValue::Null,
        DbValue::Bool(flag) => TursoValue::Integer(i64::from(*flag)),
        DbValue::Int(value) => TursoValue::Integer(*value),
        DbValue::Float(value) => TursoValue::Real(*value),
        DbValue::Text(value) => TursoValue::Text(value.clone()),
    }
}

struct ProgressGuard {
    conn: Connection,
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        let _ = self.conn.set_progress_handler(0, None::<fn() -> bool>);
    }
}

fn install_progress_handler<F>(
    conn: &Connection,
    is_cancelled: F,
) -> Result<ProgressGuard, DbError>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    conn.set_progress_handler(1000, Some(is_cancelled))
        .map_err(map_turso_error)?;
    Ok(ProgressGuard { conn: conn.clone() })
}

pub(crate) async fn sqlite_query_on_cancellable<F>(
    conn: &Connection,
    sql: &str,
    params: &[DbValue],
    is_cancelled: F,
) -> Result<Vec<Map<String, JsonValue>>, DbError>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    let _progress = install_progress_handler(conn, is_cancelled)?;
    let values = params.iter().map(to_turso_value).collect::<Vec<_>>();
    let mut rows = conn
        .query(sql, values)
        .await
        .map_err(map_turso_error)?;
    let names = rows.column_names();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.map_err(map_turso_error)? {
        let mut map = Map::new();
        for (index, name) in names.iter().enumerate() {
            let value = row.get_value(index).map_err(map_turso_error)?;
            let json = match value {
                TursoValue::Null => JsonValue::Null,
                TursoValue::Integer(value) => int_to_json(value),
                TursoValue::Real(value) => float_to_json(value),
                TursoValue::Text(value) => JsonValue::String(value),
                TursoValue::Blob(value) => bytes_to_json_string(&value),
            };
            insert_own_property(&mut map, name.clone(), json);
        }
        out.push(map);
    }
    Ok(out)
}

pub(crate) async fn sqlite_execute_on_cancellable<F>(
    conn: &Connection,
    sql: &str,
    params: &[DbValue],
    is_cancelled: F,
) -> Result<u64, DbError>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    let _progress = install_progress_handler(conn, is_cancelled)?;
    let values = params.iter().map(to_turso_value).collect::<Vec<_>>();
    conn.execute(sql, values)
        .await
        .map_err(map_turso_error)
}

pub(crate) async fn sqlite_execute_on(
    conn: &Connection,
    sql: &str,
    params: &[DbValue],
) -> Result<u64, DbError> {
    sqlite_execute_on_cancellable(conn, sql, params, || false).await
}

pub(crate) async fn sqlite_query_cancellable<F>(
    conn: &mut SqliteConn,
    sql: &str,
    params: &[DbValue],
    is_cancelled: F,
) -> Result<Vec<Map<String, JsonValue>>, DbError>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    sqlite_query_on_cancellable(&conn.connection, sql, params, is_cancelled).await
}

pub(crate) async fn sqlite_execute_cancellable<F>(
    conn: &mut SqliteConn,
    sql: &str,
    params: &[DbValue],
    is_cancelled: F,
) -> Result<u64, DbError>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    sqlite_execute_on_cancellable(&conn.connection, sql, params, is_cancelled).await
}

#[cfg(test)]
pub(crate) async fn sqlite_query(
    conn: &mut SqliteConn,
    sql: &str,
    params: &[DbValue],
) -> Result<Vec<Map<String, JsonValue>>, DbError> {
    sqlite_query_on_cancellable(&conn.connection, sql, params, || false).await
}

#[cfg(test)]
pub(crate) async fn sqlite_execute(
    conn: &mut SqliteConn,
    sql: &str,
    params: &[DbValue],
) -> Result<u64, DbError> {
    sqlite_execute_on(&conn.connection, sql, params).await
}

pub(crate) async fn sqlite_run_insert_batch(
    conn: &mut SqliteConn,
    statements: &[super::query::SqlStatement],
) -> Result<u64, DbError> {
    let transaction = conn
        .connection
        .unchecked_transaction()
        .await
        .map_err(map_turso_error)?;
    let result: Result<u64, DbError> = async {
        let mut total = 0u64;
        for statement in statements {
            total += sqlite_execute_on(&transaction, &statement.sql, &statement.params).await?;
        }
        Ok(total)
    }
    .await;
    match result {
        Ok(total) => {
            transaction.commit().await.map_err(map_turso_error)?;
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
    use crate::error::DbErrorKind;
    use crate::pool::{PoolConfig, PoolFactory};
    use crate::value::DbValue;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn pool_config() -> PoolConfig {
        PoolConfig {
            max_open: 4,
            max_idle: 2,
            max_lifetime: Duration::from_secs(60),
            max_idle_time: Duration::from_secs(60),
        }
    }

    #[test]
    fn sqlite_dsn_parse_and_pragmas() {
        let dsn = parse_sqlite_dsn(
            "file:/tmp/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        )
        .unwrap();
        assert_eq!(dsn.path, "/tmp/contact.db");
        assert!(!dsn.read_only);
        assert_eq!(
            dsn.pragmas,
            vec![
                ("busy_timeout".to_string(), "5000".to_string()),
                ("journal_mode".to_string(), "WAL".to_string())
            ]
        );

        let dsn = parse_sqlite_dsn("file:test.db?mode=ro").unwrap();
        assert_eq!(dsn.path, "test.db");
        assert!(dsn.read_only);

        let dsn = parse_sqlite_dsn("plain.db").unwrap();
        assert_eq!(dsn.path, "plain.db");
        assert!(!dsn.read_only);
        assert!(dsn.pragmas.is_empty());

        for bad in [
            "",
            "file:?mode=ro",
            "file:x?foo=bar",
            "file:x?_pragma=bad",
            "file:x?_pragma=busy_timeout(1;DROP)",
            "file:x?mode=unknown",
        ] {
            let err = parse_sqlite_dsn(bad).unwrap_err();
            assert_eq!(err.kind, DbErrorKind::InvalidConfig, "{bad:?}");
            assert!(!err.message().contains("foo"), "{bad:?}");
            assert!(!err.message().contains("DROP"), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn sqlite_pool_crud_query_conversions_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let dsn = format!(
            "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
            path.display()
        );
        let cancel = CancellationToken::new();
        let pool = create_sqlite_pool(&dsn, false, pool_config());
        let mut conn = pool.acquire(&cancel).await.unwrap();

        sqlite_execute(
            conn.conn_mut(),
            "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, n INTEGER, score REAL, data BLOB)",
            &[],
        )
        .await
        .unwrap();
        let affected = sqlite_execute(
            conn.conn_mut(),
            "INSERT INTO items (id, name, n, score) VALUES (?, ?, ?, ?)",
            &[
                DbValue::Text("a".into()),
                DbValue::Null,
                DbValue::Int(7),
                DbValue::Float(1.5),
            ],
        )
        .await
        .unwrap();
        assert_eq!(affected, 1);

        let rows = sqlite_query(
            conn.conn_mut(),
            "SELECT id, name, n, score FROM items WHERE id = ?",
            &[DbValue::Text("a".into())],
        )
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                serde_json::from_value::<serde_json::Map<String, serde_json::Value>>(
                    json!({"id": "a", "name": null, "n": 7, "score": 1.5})
                )
                .unwrap()
            ]
        );

        let rows = sqlite_query(
            conn.conn_mut(),
            "SELECT 9007199254740992 AS big, CAST(X'FF61' AS BLOB) AS b, 1.5 AS f, NULL AS n",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(rows[0]["big"], json!("9007199254740992"));
        assert_eq!(rows[0]["b"], json!("\u{fffd}a"));
        assert_eq!(rows[0]["f"], json!(1.5));
        assert!(rows[0]["n"].is_null());

        let err = sqlite_execute(
            conn.conn_mut(),
            "INSERT INTO items (id, name, n, score) VALUES (?, ?, ?, ?)",
            &[
                DbValue::Text("a".into()),
                DbValue::Text("dup".into()),
                DbValue::Int(1),
                DbValue::Float(0.0),
            ],
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ConstraintViolation);

        let err = sqlite_query(conn.conn_mut(), "NOT VALID SQL", &[])
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::OperationFailed);
        assert!(!err.message().contains("NOT VALID"));
        conn.release();

        // read-only pool rejects writes and still allows queries
        let ro_dsn = format!("file:{}?mode=ro", path.display());
        let ro_pool = create_sqlite_pool(&ro_dsn, true, pool_config());
        let mut ro_conn = ro_pool.acquire(&cancel).await.unwrap();
        let err = sqlite_execute(
            ro_conn.conn_mut(),
            "CREATE TABLE should_fail (id TEXT)",
            &[],
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ReadOnlyWrite);
        let rows = sqlite_query(ro_conn.conn_mut(), "SELECT 1 AS v", &[]).await.unwrap();
        assert_eq!(rows[0]["v"], json!(1));
        ro_conn.release();

        // invalid DSN surfaces lazily via acquire, never caches failure / leaks DSN
        let bad_pool = create_sqlite_pool("file:?mode=ro", false, pool_config());
        let err = bad_pool.acquire(&cancel).await.err().expect("invalid dsn");
        assert_eq!(err.kind, DbErrorKind::InvalidConfig);
        assert!(!err.message().contains("mode=ro"));

        let missing_dsn = format!(
            "file:{}/missing/sub/db.sqlite",
            dir.path().join("no-such-dir").display()
        );
        let bad_pool = create_sqlite_pool(&missing_dsn, false, pool_config());
        let err = bad_pool.acquire(&cancel).await.err().expect("connect fails");
        assert_eq!(err.kind, DbErrorKind::ConnectionFailed);
        assert!(!err.message().contains("db.sqlite"));
        let _ = Arc::new(());
    }

    #[test]
    fn sqlite_factory_is_object_safe_for_pool() {
        fn assert_factory<F: PoolFactory>() {}
        assert_factory::<SqliteFactory>();
    }
}
