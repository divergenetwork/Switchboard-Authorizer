//! `sql_query`: the agent's SQL, read-only, over the queue.
//!
//! The rules:
//!
//! 1. **A role that can read one thing**, the view `agent.requests`, and
//!    write nothing. The first connection as it makes it, and it is then
//!    granted the view.
//! 2. **Read-only besides**, and a statement runs at most [`TIMEOUT`]. A
//!    query cannot change either: it runs inside a `select`.
//! 3. **One statement**, prepared as written, so an error points into the
//!    agent's own SQL. Its columns are the answer's `columns`.
//! 4. **At most [`MOST`] rows**; `truncated` says there were more. Each
//!    value is as Postgres writes it in JSON, and is not read on the way:
//!    no number in a request loses a digit.

use std::time::Duration;

use diverge_sdk::container_proxy::inside::register::request::Request;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, Column as _, Executor as _, PgPool, SqlSafeStr as _, Statement as _};
use tokio::sync::OnceCell;

use crate::store::{Store, failed};

/// What `sql_schema` shows.
pub const SCHEMA: &str = include_str!("schema.sql");

/// The longest a statement runs: rule 2.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How long a connection is kept unused.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// The most rows an answer carries: rule 4.
const MOST: usize = 1000;

/// The agent's connections, made when first needed.
#[derive(Default)]
pub struct Reader(OnceCell<PgPool>);

impl Reader {
    /// Rules 1 and 2.
    async fn pool(&self, store: &Store, registered: &Request) -> Result<&PgPool, String> {
        self.0
            .get_or_try_init(|| async {
                let admin = store.instance().await?;
                let (url, role) = store.reader(registered)?;
                let set = format!("set search_path = agent; set statement_timeout = {}; set default_transaction_read_only = on;", TIMEOUT.as_millis());
                let pool = PgPoolOptions::new()
                    .max_connections(4)
                    .idle_timeout(IDLE)
                    .after_connect(move |connection, _| {
                        let set = set.clone();
                        Box::pin(async move { sqlx::raw_sql(AssertSqlSafe(set)).execute(connection).await.map(|_| ()) })
                    })
                    .connect(&url)
                    .await
                    .map_err(failed)?;
                sqlx::raw_sql(AssertSqlSafe(format!("grant usage on schema agent to {role}; grant select on agent.requests to {role};"))).execute(admin).await.map_err(failed)?;
                Ok(pool)
            })
            .await
    }

    /// Run `sql`: rules 3 and 4. The answer is JSON.
    pub async fn run(&self, store: &Store, registered: &Request, sql: &str) -> Result<String, String> {
        let sql = sql.trim().trim_end_matches(|character: char| character == ';' || character.is_whitespace());
        if sql.is_empty() {
            return Err("`sql` is empty".to_string());
        }
        let said = |error: sqlx::Error| match error {
            sqlx::Error::Database(error) => error.message().to_string(),
            error => failed(error),
        };
        let mut connection = self.pool(store, registered).await?.acquire().await.map_err(failed)?;
        let statement = (&mut *connection).prepare(AssertSqlSafe(sql.to_string()).into_sql_str()).await.map_err(said)?;
        let columns: Vec<Value> = statement.columns().iter().map(|column| json!(column.name())).collect();
        let wrapped = format!("select (select coalesce(json_agg(e.value), '[]') from json_each(row_to_json(row(t.*))) e)::text from (\n{sql}\n) as t limit {}", MOST + 1);
        let mut rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(wrapped)).fetch_all(&mut *connection).await.map_err(said)?;
        let truncated = rows.len() > MOST;
        rows.truncate(MOST);
        Ok(format!("{{\"columns\":{},\"rows\":[{}],\"truncated\":{truncated}}}", Value::Array(columns), rows.join(",\n")))
    }
}
