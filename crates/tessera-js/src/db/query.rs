//! Query building, placeholder validation, and row/value conversion.

use super::error::{DbError, DbErrorKind};
use super::value::{DbValue, insert_own_property};
use serde::Deserialize;
use serde_json::{Map, Value as JsonValue};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DbMode {
    Auto,
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriverKind {
    Sqlite,
    MySql,
    Postgres,
}

impl DriverKind {
    pub(crate) fn placeholder(self, index: usize) -> String {
        match self {
            Self::Postgres => format!("${index}"),
            Self::Sqlite | Self::MySql => "?".to_string(),
        }
    }

    pub(crate) fn quote_ident(self, ident: &str) -> Result<String, DbError> {
        let parts = validate_identifier(ident)?;
        Ok(parts
            .into_iter()
            .map(|part| self.quote_part(part))
            .collect::<Vec<_>>()
            .join("."))
    }

    fn quote_part(self, part: &str) -> String {
        match self {
            Self::MySql => format!("`{part}`"),
            Self::Sqlite | Self::Postgres => format!("\"{part}\""),
        }
    }
}

fn validate_identifier(value: &str) -> Result<Vec<&str>, DbError> {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.is_empty() || parts.len() > 2 {
        return Err(DbErrorKind::InvalidArgument.into());
    }
    for part in &parts {
        let mut chars = part.chars();
        let Some(first) = chars.next() else {
            return Err(DbErrorKind::InvalidArgument.into());
        };
        if !(first.is_ascii_alphabetic() || first == '_') {
            return Err(DbErrorKind::InvalidArgument.into());
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(DbErrorKind::InvalidArgument.into());
        }
    }
    Ok(parts)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct QuerySpec {
    pub table: String,
    #[serde(default)]
    pub wheres: Vec<WhereSpec>,
    #[serde(default)]
    pub select: Option<Vec<String>>,
    #[serde(default)]
    pub orders: Vec<String>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub offset: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum WhereSpec {
    Clause {
        clause: String,
        #[serde(default)]
        args: Vec<JsonValue>,
    },
    Object {
        values: Map<String, JsonValue>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum DbOperationSpec {
    Find {
        query: QuerySpec,
    },
    First {
        query: QuerySpec,
    },
    Count {
        query: QuerySpec,
    },
    Pluck {
        query: QuerySpec,
        column: String,
    },
    Create {
        table: String,
        rows: Vec<JsonValue>,
    },
    Update {
        query: QuerySpec,
        values: Map<String, JsonValue>,
    },
    Delete {
        query: QuerySpec,
    },
    Raw {
        sql: String,
        #[serde(default)]
        args: Vec<JsonValue>,
    },
    Exec {
        sql: String,
        #[serde(default)]
        args: Vec<JsonValue>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SqlStatement {
    pub sql: String,
    pub params: Vec<DbValue>,
}

#[derive(Debug, Clone, Copy)]
struct Placeholder {
    start: usize,
    end: usize,
    index: usize,
}

fn scan_placeholders(driver: DriverKind, sql: &str) -> Vec<Placeholder> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut placeholders = Vec::new();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while i < len {
                if driver == DriverKind::MySql
                    && bytes[i] == b'\\'
                    && quote != b'`'
                    && i + 1 < len
                {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            continue;
        }
        if driver == DriverKind::MySql && b == b'#' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if driver != DriverKind::Postgres && b == b'?' {
            placeholders.push(Placeholder {
                start: i,
                end: i + 1,
                index: 0,
            });
            i += 1;
            continue;
        }
        if driver == DriverKind::Postgres && b == b'$' {
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                if let Ok(index) = sql[i + 1..j].parse::<usize>() {
                    placeholders.push(Placeholder {
                        start: i,
                        end: j,
                        index,
                    });
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    placeholders
}

fn validate_clause(
    driver: DriverKind,
    clause: &str,
    arg_count: usize,
) -> Result<Vec<Placeholder>, DbError> {
    if clause.trim().is_empty() {
        return Err(DbErrorKind::InvalidArgument.into());
    }
    let placeholders = scan_placeholders(driver, clause);
    match driver {
        DriverKind::Postgres => {
            let mut seen = BTreeSet::new();
            for placeholder in &placeholders {
                if placeholder.index == 0 || placeholder.index > arg_count {
                    return Err(DbErrorKind::InvalidArgument.into());
                }
                seen.insert(placeholder.index);
            }
            if seen.len() != arg_count {
                return Err(DbErrorKind::InvalidArgument.into());
            }
        }
        DriverKind::Sqlite | DriverKind::MySql => {
            if placeholders.len() != arg_count {
                return Err(DbErrorKind::InvalidArgument.into());
            }
        }
    }
    Ok(placeholders)
}

fn rewrite_postgres_clause(
    clause: &str,
    placeholders: &[Placeholder],
    offset: usize,
) -> String {
    if offset == 0 || placeholders.is_empty() {
        return clause.to_string();
    }
    let mut out = String::with_capacity(clause.len() + placeholders.len() * 2);
    let mut cursor = 0usize;
    for placeholder in placeholders {
        out.push_str(&clause[cursor..placeholder.start]);
        out.push('$');
        out.push_str(&(placeholder.index + offset).to_string());
        cursor = placeholder.end;
    }
    out.push_str(&clause[cursor..]);
    out
}

fn convert_args(args: &[JsonValue]) -> Result<Vec<DbValue>, DbError> {
    args.iter().map(DbValue::from_json_scalar).collect()
}

fn render_where(
    driver: DriverKind,
    wheres: &[WhereSpec],
    param_offset: usize,
) -> Result<Option<(String, Vec<DbValue>)>, DbError> {
    let mut parts = Vec::new();
    let mut params = Vec::new();
    for where_spec in wheres {
        match where_spec {
            WhereSpec::Object { values } => {
                if values.is_empty() {
                    continue;
                }
                let mut conditions = Vec::new();
                for (column, raw) in values {
                    let quoted = driver.quote_ident(column)?;
                    let value = DbValue::from_json_scalar(raw)?;
                    if matches!(value, DbValue::Null) {
                        conditions.push(format!("{quoted} IS NULL"));
                    } else {
                        let index = param_offset + params.len() + 1;
                        conditions.push(format!("{quoted} = {}", driver.placeholder(index)));
                        params.push(value);
                    }
                }
                if !conditions.is_empty() {
                    parts.push(conditions.join(" AND "));
                }
            }
            WhereSpec::Clause { clause, args } => {
                let placeholders = validate_clause(driver, clause, args.len())?;
                let converted = convert_args(args)?;
                let sql = if driver == DriverKind::Postgres {
                    rewrite_postgres_clause(clause, &placeholders, param_offset + params.len())
                } else {
                    clause.clone()
                };
                parts.push(sql);
                params.extend(converted);
            }
        }
    }
    if parts.is_empty() {
        Ok(None)
    } else {
        Ok(Some((parts.join(" AND "), params)))
    }
}

fn select_expr(driver: DriverKind, item: &str) -> Result<String, DbError> {
    if item == "*" {
        return Ok("*".to_string());
    }
    if let Some(prefix) = item.strip_suffix(".*") {
        let quoted = driver.quote_ident(prefix)?;
        return Ok(format!("{quoted}.*"));
    }
    driver.quote_ident(item)
}

fn append_limit_offset(
    driver: DriverKind,
    sql: &mut String,
    limit: Option<u64>,
    offset: Option<u64>,
) {
    match (limit, offset) {
        (Some(limit), Some(offset)) => {
            sql.push_str(&format!(" LIMIT {limit} OFFSET {offset}"));
        }
        (Some(limit), None) => {
            sql.push_str(&format!(" LIMIT {limit}"));
        }
        (None, Some(offset)) => match driver {
            DriverKind::Postgres => sql.push_str(&format!(" OFFSET {offset}")),
            DriverKind::Sqlite => sql.push_str(&format!(" LIMIT -1 OFFSET {offset}")),
            DriverKind::MySql => {
                sql.push_str(&format!(" LIMIT 18446744073709551615 OFFSET {offset}"));
            }
        },
        (None, None) => {}
    }
}

fn validate_orders(orders: &[String]) -> Result<(), DbError> {
    for order in orders {
        if order.trim().is_empty() {
            return Err(DbErrorKind::InvalidArgument.into());
        }
    }
    Ok(())
}

fn append_order_by(sql: &mut String, orders: &[String]) -> Result<(), DbError> {
    if orders.is_empty() {
        return Ok(());
    }
    validate_orders(orders)?;
    sql.push_str(" ORDER BY ");
    sql.push_str(
        &orders
            .iter()
            .map(|order| order.trim())
            .collect::<Vec<_>>()
            .join(", "),
    );
    Ok(())
}

fn render_select(
    driver: DriverKind,
    query: &QuerySpec,
    select: SelectKind<'_>,
) -> Result<SqlStatement, DbError> {
    let table = driver.quote_ident(&query.table)?;
    let (mut sql, mut params) = match select {
        SelectKind::Find | SelectKind::First => {
            let columns = match &query.select {
                Some(items) => {
                    if items.is_empty() {
                        return Err(DbErrorKind::InvalidArgument.into());
                    }
                    items
                        .iter()
                        .map(|item| select_expr(driver, item))
                        .collect::<Result<Vec<_>, _>>()?
                        .join(", ")
                }
                None => "*".to_string(),
            };
            let mut sql = format!("SELECT {columns} FROM {table}");
            let mut params = Vec::new();
            if let Some((where_sql, where_params)) = render_where(driver, &query.wheres, 0)? {
                sql.push_str(" WHERE ");
                sql.push_str(&where_sql);
                params.extend(where_params);
            }
            append_order_by(&mut sql, &query.orders)?;
            let limit = match select {
                SelectKind::First if query.limit.is_none() => Some(1),
                _ => query.limit,
            };
            append_limit_offset(driver, &mut sql, limit, query.offset);
            (sql, params)
        }
        SelectKind::Count => {
            let mut sql = format!("SELECT COUNT(*) AS {} FROM {table}", driver.quote_ident("count")?);
            let mut params = Vec::new();
            if let Some((where_sql, where_params)) = render_where(driver, &query.wheres, 0)? {
                sql.push_str(" WHERE ");
                sql.push_str(&where_sql);
                params.extend(where_params);
            }
            (sql, params)
        }
        SelectKind::Pluck(column) => {
            let quoted = driver.quote_ident(column)?;
            let mut sql = format!("SELECT {quoted} FROM {table}");
            let mut params = Vec::new();
            if let Some((where_sql, where_params)) = render_where(driver, &query.wheres, 0)? {
                sql.push_str(" WHERE ");
                sql.push_str(&where_sql);
                params.extend(where_params);
            }
            append_order_by(&mut sql, &query.orders)?;
            append_limit_offset(driver, &mut sql, query.limit, query.offset);
            (sql, params)
        }
    };
    // Bind order is accumulated in construction order above; avoid unused mut lint.
    let _ = &mut sql;
    let _ = &mut params;
    Ok(SqlStatement { sql, params })
}

#[derive(Clone, Copy)]
enum SelectKind<'a> {
    Find,
    First,
    Count,
    Pluck(&'a str),
}

pub(crate) fn render_create_rows(
    driver: DriverKind,
    table: &str,
    rows: &[JsonValue],
) -> Result<Vec<SqlStatement>, DbError> {
    if rows.is_empty() {
        return Err(DbErrorKind::InvalidArgument.into());
    }
    let quoted_table = driver.quote_ident(table)?;
    let mut statements = Vec::with_capacity(rows.len());
    for row in rows {
        let JsonValue::Object(values) = row else {
            return Err(DbErrorKind::InvalidArgument.into());
        };
        if values.is_empty() {
            return Err(DbErrorKind::InvalidArgument.into());
        }
        let mut columns = Vec::with_capacity(values.len());
        let mut params = Vec::with_capacity(values.len());
        for (column, raw) in values {
            columns.push(driver.quote_ident(column)?);
            params.push(DbValue::from_json_scalar(raw)?);
        }
        let placeholders = (1..=columns.len())
            .map(|index| driver.placeholder(index))
            .collect::<Vec<_>>()
            .join(", ");
        statements.push(SqlStatement {
            sql: format!(
                "INSERT INTO {quoted_table} ({}) VALUES ({placeholders})",
                columns.join(", ")
            ),
            params,
        });
    }
    Ok(statements)
}

pub(crate) fn render_operation(
    driver: DriverKind,
    mode: DbMode,
    spec: &DbOperationSpec,
) -> Result<SqlStatement, DbError> {
    match spec {
        DbOperationSpec::Find { query } => render_select(driver, query, SelectKind::Find),
        DbOperationSpec::First { query } => render_select(driver, query, SelectKind::First),
        DbOperationSpec::Count { query } => render_select(driver, query, SelectKind::Count),
        DbOperationSpec::Pluck { query, column } => {
            validate_identifier(column)?;
            render_select(driver, query, SelectKind::Pluck(column))
        }
        DbOperationSpec::Create { table, rows } => {
            if mode == DbMode::Read {
                return Err(DbErrorKind::ReadOnlyWrite.into());
            }
            let statements = render_create_rows(driver, table, rows)?;
            if statements.len() != 1 {
                return Err(DbErrorKind::InvalidArgument.into());
            }
            Ok(statements.into_iter().next().expect("one create statement"))
        }
        DbOperationSpec::Update { query, values } => {
            if mode == DbMode::Read {
                return Err(DbErrorKind::ReadOnlyWrite.into());
            }
            if values.is_empty() {
                return Err(DbErrorKind::InvalidArgument.into());
            }
            let table = driver.quote_ident(&query.table)?;
            let mut set_parts = Vec::with_capacity(values.len());
            let mut params = Vec::with_capacity(values.len());
            for (column, raw) in values {
                let quoted = driver.quote_ident(column)?;
                params.push(DbValue::from_json_scalar(raw)?);
                let index = params.len();
                set_parts.push(format!("{quoted} = {}", driver.placeholder(index)));
            }
            let Some((where_sql, where_params)) =
                render_where(driver, &query.wheres, params.len())?
            else {
                return Err(DbErrorKind::UpdateRequiresWhere.into());
            };
            params.extend(where_params);
            Ok(SqlStatement {
                sql: format!(
                    "UPDATE {table} SET {} WHERE {where_sql}",
                    set_parts.join(", ")
                ),
                params,
            })
        }
        DbOperationSpec::Delete { query } => {
            if mode == DbMode::Read {
                return Err(DbErrorKind::ReadOnlyWrite.into());
            }
            let table = driver.quote_ident(&query.table)?;
            let Some((where_sql, params)) = render_where(driver, &query.wheres, 0)? else {
                return Err(DbErrorKind::DeleteRequiresWhere.into());
            };
            Ok(SqlStatement {
                sql: format!("DELETE FROM {table} WHERE {where_sql}"),
                params,
            })
        }
        DbOperationSpec::Raw { sql, args } => {
            if sql.trim().is_empty() {
                return Err(DbErrorKind::InvalidArgument.into());
            }
            Ok(SqlStatement {
                sql: sql.clone(),
                params: convert_args(args)?,
            })
        }
        DbOperationSpec::Exec { sql, args } => {
            if mode == DbMode::Read {
                return Err(DbErrorKind::ReadOnlyWrite.into());
            }
            if sql.trim().is_empty() {
                return Err(DbErrorKind::InvalidArgument.into());
            }
            Ok(SqlStatement {
                sql: sql.clone(),
                params: convert_args(args)?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::value::{bytes_to_json_string, float_to_json, int_to_json};
    use serde_json::{Map, Value, json};

    fn map(entries: &[(&str, Value)]) -> Map<String, Value> {
        let mut result = Map::new();
        for (key, value) in entries {
            result.insert((*key).to_string(), value.clone());
        }
        result
    }

    fn clause(sql: &str, args: Vec<Value>) -> WhereSpec {
        WhereSpec::Clause {
            clause: sql.to_string(),
            args,
        }
    }

    fn query(table: &str) -> QuerySpec {
        QuerySpec {
            table: table.to_string(),
            wheres: Vec::new(),
            select: None,
            orders: Vec::new(),
            limit: None,
            offset: None,
        }
    }

    fn find(query: QuerySpec) -> DbOperationSpec {
        DbOperationSpec::Find { query }
    }

    #[test]
    fn query_builder_quotes_identifiers_and_placeholders_per_driver() {
        let mut q = query("main.items");
        q.wheres.push(WhereSpec::Object {
            values: map(&[("id", json!("a")), ("note", Value::Null)]),
        });
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &find(q.clone())).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT * FROM \"main\".\"items\" WHERE \"id\" = ? AND \"note\" IS NULL"
        );
        assert_eq!(stmt.params, vec![DbValue::Text("a".into())]);

        let stmt = render_operation(DriverKind::MySql, DbMode::Auto, &find(q)).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT * FROM `main`.`items` WHERE `id` = ? AND `note` IS NULL"
        );

        let mut q = query("items");
        q.wheres.push(clause("id = $1", vec![json!("a")]));
        q.wheres.push(clause("n >= $1", vec![json!(3)]));
        q.select = Some(vec!["id".into(), "name".into()]);
        q.orders.push("name asc".into());
        q.limit = Some(5);
        q.offset = Some(0);
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &find(q.clone())).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT \"id\", \"name\" FROM \"items\" WHERE id = $1 AND n >= $2 ORDER BY name asc LIMIT 5 OFFSET 0"
        );
        assert_eq!(
            stmt.params,
            vec![DbValue::Text("a".into()), DbValue::Int(3)]
        );

        let mut q_sqlite = query("items");
        q_sqlite.wheres.push(clause("id = ?", vec![json!("a")]));
        q_sqlite.wheres.push(clause("n >= ?", vec![json!(3)]));
        q_sqlite.select = Some(vec!["id".into(), "name".into()]);
        q_sqlite.orders.push("name asc".into());
        q_sqlite.limit = Some(5);
        q_sqlite.offset = Some(0);
        let stmt =
            render_operation(DriverKind::Sqlite, DbMode::Auto, &find(q_sqlite.clone())).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT \"id\", \"name\" FROM \"items\" WHERE id = ? AND n >= ? ORDER BY name asc LIMIT 5 OFFSET 0"
        );

        // count ignores select/order/limit/offset
        let count = DbOperationSpec::Count {
            query: q_sqlite.clone(),
        };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &count).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT COUNT(*) AS \"count\" FROM \"items\" WHERE id = ? AND n >= ?"
        );
        let count = DbOperationSpec::Count { query: q.clone() };
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &count).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT COUNT(*) AS \"count\" FROM \"items\" WHERE id = $1 AND n >= $2"
        );
        let mut q_mysql = query("items");
        q_mysql.wheres.push(clause("id = ?", vec![json!("a")]));
        q_mysql.wheres.push(clause("n >= ?", vec![json!(3)]));
        let count = DbOperationSpec::Count { query: q_mysql };
        let stmt = render_operation(DriverKind::MySql, DbMode::Auto, &count).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT COUNT(*) AS `count` FROM `items` WHERE id = ? AND n >= ?"
        );

        // first adds LIMIT 1 only when limit is unset
        let first = DbOperationSpec::First {
            query: query("items"),
        };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &first).unwrap();
        assert_eq!(stmt.sql, "SELECT * FROM \"items\" LIMIT 1");
        let mut q = query("items");
        q.limit = Some(7);
        let first = DbOperationSpec::First { query: q };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &first).unwrap();
        assert_eq!(stmt.sql, "SELECT * FROM \"items\" LIMIT 7");

        let mut q = query("items");
        q.orders.push("id".into());
        q.limit = Some(2);
        let pluck = DbOperationSpec::Pluck {
            query: q,
            column: "name".into(),
        };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &pluck).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT \"name\" FROM \"items\" ORDER BY id LIMIT 2"
        );

        // limit(0)/offset(0) are preserved
        let mut q = query("items");
        q.limit = Some(0);
        q.offset = Some(0);
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &find(q)).unwrap();
        assert_eq!(stmt.sql, "SELECT * FROM \"items\" LIMIT 0 OFFSET 0");

        // create single row + update/delete argument order
        let create = DbOperationSpec::Create {
            table: "items".into(),
            rows: vec![json!({"id": "a", "name": "x"})],
        };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &create).unwrap();
        assert_eq!(
            stmt.sql,
            "INSERT INTO \"items\" (\"id\", \"name\") VALUES (?, ?)"
        );
        assert_eq!(
            stmt.params,
            vec![DbValue::Text("a".into()), DbValue::Text("x".into())]
        );
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &create).unwrap();
        assert_eq!(
            stmt.sql,
            "INSERT INTO \"items\" (\"id\", \"name\") VALUES ($1, $2)"
        );
        let stmt = render_operation(DriverKind::MySql, DbMode::Auto, &create).unwrap();
        assert_eq!(
            stmt.sql,
            "INSERT INTO `items` (`id`, `name`) VALUES (?, ?)"
        );

        let mut q = query("items");
        q.wheres.push(clause("id = $1", vec![json!("a")]));
        let update = DbOperationSpec::Update {
            query: q.clone(),
            values: map(&[("name", json!("x")), ("n", json!(2))]),
        };
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &update).unwrap();
        assert_eq!(
            stmt.sql,
            "UPDATE \"items\" SET \"n\" = $1, \"name\" = $2 WHERE id = $3"
        );
        assert_eq!(
            stmt.params,
            vec![
                DbValue::Int(2),
                DbValue::Text("x".into()),
                DbValue::Text("a".into())
            ]
        );
        let mut q_sqlite = query("items");
        q_sqlite.wheres.push(clause("id = ?", vec![json!("a")]));
        let update_sqlite = DbOperationSpec::Update {
            query: q_sqlite.clone(),
            values: map(&[("name", json!("x")), ("n", json!(2))]),
        };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &update_sqlite).unwrap();
        assert_eq!(
            stmt.sql,
            "UPDATE \"items\" SET \"n\" = ?, \"name\" = ? WHERE id = ?"
        );
        assert_eq!(
            stmt.params,
            vec![
                DbValue::Int(2),
                DbValue::Text("x".into()),
                DbValue::Text("a".into())
            ]
        );

        let delete = DbOperationSpec::Delete { query: q };
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &delete).unwrap();
        assert_eq!(stmt.sql, "DELETE FROM \"items\" WHERE id = $1");
        assert_eq!(stmt.params, vec![DbValue::Text("a".into())]);
        let delete_sqlite = DbOperationSpec::Delete { query: q_sqlite };
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &delete_sqlite).unwrap();
        assert_eq!(stmt.sql, "DELETE FROM \"items\" WHERE id = ?");
    }

    #[test]
    fn postgres_where_clauses_are_validated_and_renumbered() {
        let mut q = query("items");
        q.wheres.push(clause("id = $1", vec![json!("a")]));
        q.wheres
            .push(clause("n >= $1 AND n <= $2", vec![json!(3), json!(10)]));
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &find(q)).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT * FROM \"items\" WHERE id = $1 AND n >= $2 AND n <= $3"
        );
        assert_eq!(
            stmt.params,
            vec![
                DbValue::Text("a".into()),
                DbValue::Int(3),
                DbValue::Int(10)
            ]
        );

        // `$` inside string literals/comments is not a placeholder.
        let mut q = query("items");
        q.wheres.push(clause(
            "name = $1 AND note = '$2' /* $3 */ -- $4\n AND n = $2",
            vec![json!("a"), json!(2)],
        ));
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &find(q)).unwrap();
        assert!(stmt.sql.contains("$1"));
        assert!(stmt.sql.contains("'$2'"));
        assert!(stmt.sql.contains("/* $3 */"));
        assert!(stmt.sql.contains("-- $4"));
        assert!(stmt.sql.contains("n = $2"));
        assert_eq!(stmt.params.len(), 2);

        // invalid PostgreSQL placeholders
        for (sql, args) in [
            ("id = $2", vec![json!("a")]),
            ("id = $1 AND n = $3", vec![json!("a"), json!(2)]),
            ("id = $0", vec![json!("a")]),
            ("id = $x", vec![json!("a")]),
        ] {
            let mut q = query("items");
            q.wheres.push(clause(sql, args));
            let err = render_operation(DriverKind::Postgres, DbMode::Auto, &find(q)).unwrap_err();
            assert_eq!(err.kind, DbErrorKind::InvalidArgument, "{sql}");
        }

        // placeholders in quoted identifiers/strings don't count for SQLite/MySQL
        let mut q = query("items");
        q.wheres
            .push(clause("name = '?' AND \"a?b\" = ?", vec![json!("x")]));
        let stmt = render_operation(DriverKind::Sqlite, DbMode::Auto, &find(q)).unwrap();
        assert_eq!(
            stmt.sql,
            "SELECT * FROM \"items\" WHERE name = '?' AND \"a?b\" = ?"
        );
    }

    #[test]
    fn invalid_inputs_and_unsupported_values_are_rejected() {
        let q = query("bad-name");
        let err = render_operation(DriverKind::Sqlite, DbMode::Auto, &find(q)).unwrap_err();
        assert_eq!(err.kind, DbErrorKind::InvalidArgument);

        for spec in [
            DbOperationSpec::Pluck {
                query: query("items"),
                column: "bad-col".into(),
            },
            DbOperationSpec::Find {
                query: {
                    let mut q = query("items");
                    q.select = Some(vec!["id; DROP TABLE items".into()]);
                    q
                },
            },
            DbOperationSpec::Find {
                query: {
                    let mut q = query("items");
                    q.wheres.push(clause("   ", vec![]));
                    q
                },
            },
            DbOperationSpec::Find {
                query: {
                    let mut q = query("items");
                    q.wheres.push(clause("id = ?", vec![]));
                    q
                },
            },
            DbOperationSpec::Find {
                query: {
                    let mut q = query("items");
                    q.wheres.push(clause("id = ?", vec![json!({"a": 1})]));
                    q
                },
            },
            DbOperationSpec::Update {
                query: query("items"),
                values: map(&[("name", json!("x"))]),
            },
            DbOperationSpec::Delete {
                query: query("items"),
            },
            DbOperationSpec::Create {
                table: "items".into(),
                rows: vec![],
            },
            DbOperationSpec::Create {
                table: "items".into(),
                rows: vec![json!({})],
            },
            DbOperationSpec::Create {
                table: "items".into(),
                rows: vec![json!({"id": ["x"]})],
            },
            DbOperationSpec::Raw {
                sql: "   ".into(),
                args: vec![],
            },
            DbOperationSpec::Exec {
                sql: "".into(),
                args: vec![],
            },
            DbOperationSpec::Update {
                query: {
                    let mut q = query("items");
                    q.wheres.push(clause("id = ?", vec![json!("a")]));
                    q
                },
                values: map(&[]),
            },
        ] {
            let err = render_operation(DriverKind::Sqlite, DbMode::Auto, &spec)
                .expect_err("invalid spec must fail");
            assert!(
                matches!(
                    err.kind,
                    DbErrorKind::InvalidArgument
                        | DbErrorKind::UnsupportedValue
                        | DbErrorKind::InvalidType
                        | DbErrorKind::UpdateRequiresWhere
                        | DbErrorKind::DeleteRequiresWhere
                ),
                "{spec:?} -> {:?}",
                err.kind
            );
        }

        // raw/exec SQL is never rewritten; mode read rejects exec/writes
        let raw = DbOperationSpec::Raw {
            sql: "SELECT ? AS a, '$1' AS b".into(),
            args: vec![json!(7)],
        };
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &raw).unwrap();
        assert_eq!(stmt.sql, "SELECT ? AS a, '$1' AS b");
        assert_eq!(stmt.params, vec![DbValue::Int(7)]);
        let exec = DbOperationSpec::Exec {
            sql: "UPDATE items SET n = n + 1 WHERE id = $1".into(),
            args: vec![json!("a")],
        };
        let stmt = render_operation(DriverKind::Postgres, DbMode::Auto, &exec).unwrap();
        assert_eq!(stmt.sql, "UPDATE items SET n = n + 1 WHERE id = $1");
        assert!(matches!(
            render_operation(DriverKind::Postgres, DbMode::Read, &exec)
                .unwrap_err()
                .kind,
            DbErrorKind::ReadOnlyWrite
        ));
        let create = DbOperationSpec::Create {
            table: "items".into(),
            rows: vec![json!({"id": "a"})],
        };
        assert!(matches!(
            render_operation(DriverKind::Sqlite, DbMode::Read, &create)
                .unwrap_err()
                .kind,
            DbErrorKind::ReadOnlyWrite
        ));

        // non-finite scalar conversion
        assert!(matches!(
            DbValue::from_json_scalar(&Value::Array(vec![])).unwrap_err().kind,
            DbErrorKind::InvalidType
        ));
        assert!(matches!(
            DbValue::from_json_scalar(&json!({"a": 1})).unwrap_err().kind,
            DbErrorKind::InvalidType
        ));
    }

    #[test]
    fn safe_property_insertion_handles_proto() {
        let mut map = Map::new();
        insert_own_property(&mut map, "__proto__".into(), json!("safe"));
        insert_own_property(&mut map, "constructor".into(), json!(1));
        assert_eq!(map.get("__proto__"), Some(&json!("safe")));
        assert_eq!(map.get("constructor"), Some(&json!(1)));
        let value = Value::Object(map);
        assert_eq!(value["__proto__"], json!("safe"));

        assert_eq!(int_to_json(42), json!(42));
        assert_eq!(int_to_json(9_007_199_254_740_992), json!("9007199254740992"));
        assert_eq!(float_to_json(f64::NAN), Value::Null);
        assert_eq!(bytes_to_json_string(&[0xff, b'a']), json!("\u{fffd}a"));
    }
}
