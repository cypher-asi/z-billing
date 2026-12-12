//! What a schema contains, read from the PostgreSQL catalog as comparable facts.
//!
//! The same queries read the reference schema (the migrations run in a scratch
//! schema) and the live one, on the same server, so the server's own rendering
//! of types, defaults and definitions is identical on both sides. Names of the
//! schema itself are removed from every definition.

use std::collections::BTreeSet;
use std::fmt;

use sqlx::PgConnection;

/// The table that records applied migrations. It is not part of the schema
/// the migrations describe, so it is left out of every snapshot.
const RECORD_TABLE_PREFIX: &str = "\\_sqlx%";

/// One thing a schema contains.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Fact {
    /// A table.
    Table {
        /// Table name.
        table: String,
    },
    /// A column, with everything that decides what it accepts.
    Column {
        /// Table name.
        table: String,
        /// Column name.
        column: String,
        /// Type as `format_type` renders it.
        data_type: String,
        /// Whether the column is `NOT NULL`.
        not_null: bool,
        /// Default expression as `pg_get_expr` renders it.
        default: Option<String>,
        /// `a` or `d` for identity columns, empty otherwise.
        identity: String,
    },
    /// A primary key, unique, check, foreign key or exclusion constraint.
    Constraint {
        /// Table name.
        table: String,
        /// Constraint name.
        name: String,
        /// Definition as `pg_get_constraintdef` renders it.
        definition: String,
    },
    /// An index that does not back a constraint.
    Index {
        /// Table name.
        table: String,
        /// Index name.
        name: String,
        /// Definition as `pg_get_indexdef` renders it.
        definition: String,
    },
    /// A trigger that is not internal.
    Trigger {
        /// Table name.
        table: String,
        /// Trigger name.
        name: String,
        /// Definition as `pg_get_triggerdef` renders it.
        definition: String,
    },
    /// A function: name, argument types and result type.
    Function {
        /// `name(arguments) result`.
        signature: String,
    },
}

impl Fact {
    /// The table this fact belongs to, if any.
    #[must_use]
    pub fn table(&self) -> Option<&str> {
        match self {
            Self::Table { table }
            | Self::Column { table, .. }
            | Self::Constraint { table, .. }
            | Self::Index { table, .. }
            | Self::Trigger { table, .. } => Some(table),
            Self::Function { .. } => None,
        }
    }
}

impl fmt::Display for Fact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Table { table } => write!(f, "table {table}"),
            Self::Column {
                table,
                column,
                data_type,
                not_null,
                default,
                identity,
            } => {
                write!(f, "column {table}.{column} {data_type}")?;
                if *not_null {
                    write!(f, " not null")?;
                }
                if let Some(default) = default {
                    write!(f, " default {default}")?;
                }
                if !identity.is_empty() {
                    write!(f, " identity")?;
                }
                Ok(())
            }
            Self::Constraint {
                table,
                name,
                definition,
            } => write!(f, "constraint {name} on {table}: {definition}"),
            Self::Index {
                name, definition, ..
            } => write!(f, "index {name}: {definition}"),
            Self::Trigger {
                name, definition, ..
            } => write!(f, "trigger {name}: {definition}"),
            Self::Function { signature } => write!(f, "function {signature}"),
        }
    }
}

/// Every fact of `schema`, except the migration record table.
///
/// # Errors
///
/// Returns the database error when a catalog query fails.
pub async fn snapshot(conn: &mut PgConnection, schema: &str) -> sqlx::Result<BTreeSet<Fact>> {
    let mut facts = BTreeSet::new();
    facts.extend(tables(conn, schema).await?);
    facts.extend(columns(conn, schema).await?);
    // NOT NULL constraints (PostgreSQL 18) are already part of the column facts.
    let constraints = named_definitions(
        conn,
        schema,
        "SELECT c.relname::text, con.conname::text, pg_get_constraintdef(con.oid) \
         FROM pg_constraint con \
         JOIN pg_class c ON c.oid = con.conrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relname NOT LIKE $2 AND con.contype <> 'n'",
    )
    .await?;
    facts.extend(
        constraints
            .into_iter()
            .map(|(table, name, definition)| Fact::Constraint {
                table,
                name,
                definition,
            }),
    );
    let indexes = named_definitions(
        conn,
        schema,
        "SELECT t.relname::text, i.relname::text, pg_get_indexdef(i.oid) \
         FROM pg_index x \
         JOIN pg_class i ON i.oid = x.indexrelid \
         JOIN pg_class t ON t.oid = x.indrelid \
         JOIN pg_namespace n ON n.oid = t.relnamespace \
         WHERE n.nspname = $1 AND t.relname NOT LIKE $2 \
           AND NOT EXISTS (SELECT 1 FROM pg_constraint con \
                           WHERE con.conindid = x.indexrelid AND con.contype IN ('p', 'u', 'x'))",
    )
    .await?;
    facts.extend(
        indexes
            .into_iter()
            .map(|(table, name, definition)| Fact::Index {
                table,
                name,
                definition,
            }),
    );
    let triggers = named_definitions(
        conn,
        schema,
        "SELECT c.relname::text, t.tgname::text, pg_get_triggerdef(t.oid) \
         FROM pg_trigger t \
         JOIN pg_class c ON c.oid = t.tgrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relname NOT LIKE $2 AND NOT t.tgisinternal",
    )
    .await?;
    facts.extend(
        triggers
            .into_iter()
            .map(|(table, name, definition)| Fact::Trigger {
                table,
                name,
                definition,
            }),
    );
    facts.extend(functions(conn, schema).await?);
    Ok(facts)
}

async fn tables(conn: &mut PgConnection, schema: &str) -> sqlx::Result<Vec<Fact>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT c.relname::text FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p') AND c.relname NOT LIKE $2",
    )
    .bind(schema)
    .bind(RECORD_TABLE_PREFIX)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(table,)| Fact::Table { table })
        .collect())
}

async fn columns(conn: &mut PgConnection, schema: &str) -> sqlx::Result<Vec<Fact>> {
    let rows: Vec<(String, String, String, bool, Option<String>, String)> = sqlx::query_as(
        "SELECT c.relname::text, a.attname::text, format_type(a.atttypid, a.atttypmod), \
                a.attnotnull, pg_get_expr(d.adbin, d.adrelid), a.attidentity::text \
         FROM pg_attribute a \
         JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p') AND c.relname NOT LIKE $2 \
           AND a.attnum > 0 AND NOT a.attisdropped",
    )
    .bind(schema)
    .bind(RECORD_TABLE_PREFIX)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(table, column, data_type, not_null, default, identity)| Fact::Column {
                table,
                column,
                data_type: strip_schema(&data_type, schema),
                not_null,
                default: default.map(|d| strip_schema(&d, schema)),
                identity,
            },
        )
        .collect())
}

/// Rows of (table, name, definition) for a query taking the schema and the
/// record table pattern; definitions lose their schema qualifiers.
async fn named_definitions(
    conn: &mut PgConnection,
    schema: &str,
    sql: &'static str,
) -> sqlx::Result<Vec<(String, String, String)>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(sql)
        .bind(schema)
        .bind(RECORD_TABLE_PREFIX)
        .fetch_all(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(table, name, definition)| (table, name, strip_schema(&definition, schema)))
        .collect())
}

async fn functions(conn: &mut PgConnection, schema: &str) -> sqlx::Result<Vec<Fact>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT p.proname::text || '(' || pg_get_function_identity_arguments(p.oid) || ') ' \
                || pg_get_function_result(p.oid) \
         FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = $1 AND p.prokind = 'f'",
    )
    .bind(schema)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(signature,)| Fact::Function {
            signature: strip_schema(&signature, schema),
        })
        .collect())
}

/// Remove `schema.` and `"schema".` qualifiers from a catalog rendering.
fn strip_schema(text: &str, schema: &str) -> String {
    text.replace(&format!("{}.", quote_ident(schema)), "")
        .replace(&format!("{schema}."), "")
}

/// Quote an identifier for SQL.
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_plain_and_quoted_schema_qualifiers() {
        assert_eq!(
            strip_schema(
                "CREATE INDEX i ON zpay_ref.accounts USING btree (user_id)",
                "zpay_ref"
            ),
            "CREATE INDEX i ON accounts USING btree (user_id)"
        );
        assert_eq!(
            strip_schema("EXECUTE FUNCTION \"Odd\".f()", "Odd"),
            "EXECUTE FUNCTION f()"
        );
    }

    #[test]
    fn quotes_identifiers() {
        assert_eq!(quote_ident("accounts"), "\"accounts\"");
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn describes_columns_in_one_line() {
        let column = Fact::Column {
            table: "accounts".into(),
            column: "is_zero_pro".into(),
            data_type: "boolean".into(),
            not_null: true,
            default: Some("false".into()),
            identity: String::new(),
        };
        assert_eq!(
            column.to_string(),
            "column accounts.is_zero_pro boolean not null default false"
        );
        assert_eq!(column.table(), Some("accounts"));
    }
}
