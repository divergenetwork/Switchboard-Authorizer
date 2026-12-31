//! What is kept, in the tool's database: the versions of the script.
//!
//! The proxy beside the program serves it Postgres on the loopback, in
//! three scopes. One is used here: **`Instance`**, this tool's alone,
//! which goes with the tool.
//!
//! The rules:
//!
//! 1. **The script is its newest version.** Version 0 is [`STARTER`]: it
//!    is there before any other, and is kept in no row.
//! 2. **A change is a new version**, one more than the one it was made
//!    from. Where that is not the newest any more, there is no change: of
//!    two made at once from one version, one is kept.
//! 3. **The last [`KEPT`] are kept**, and version 0.

use chrono::{DateTime, Utc};
use diverge_sdk::container_proxy::inside::{Client, Scope};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row as _};
use tokio::sync::OnceCell;

/// The script before its agent writes one: rule 1.
pub const STARTER: &str = "from switchboard import Approve, Deny, Queue\n\n\ndef authorize(caller, path, request):\n    return Queue()\n";

/// How many versions are kept: rule 3.
pub const KEPT: i64 = 100;

/// How many times making the table is tried.
const ENSURED: u32 = 3;

/// The versions.
const VERSIONS: &str = "create table if not exists versions (version bigint primary key, script text not null, made_at timestamptz not null default now())";

/// A version, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Its number.
    pub version: i64,
    /// Its text.
    pub script: String,
}

/// A version, without its text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Listed {
    /// Its number.
    pub version: i64,
    /// When it was made; nothing of version 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub made_at: Option<DateTime<Utc>>,
    /// How large it is.
    pub bytes: i64,
}

/// Version 0: rule 1.
fn starter() -> Version {
    Version { version: 0, script: STARTER.to_string() }
}

/// What a database's failure says.
fn failed(error: sqlx::Error) -> String {
    format!("the database could not be used: {error}")
}

/// The pool, made and its table ensured on first use. A failure leaves
/// nothing behind, so the next use tries again.
#[derive(Default)]
pub struct Store {
    /// Where the database is, where it is not the proxy's.
    at: Option<String>,
    instance: OnceCell<PgPool>,
}

impl Store {
    /// A store on the database at `url`, and not on the proxy's.
    #[cfg(test)]
    pub fn at(url: String) -> Store {
        Store { at: Some(url), instance: OnceCell::new() }
    }

    /// This tool's database.
    async fn instance(&self) -> Result<&PgPool, String> {
        self.instance
            .get_or_try_init(|| async {
                let url = self.at.clone().unwrap_or_else(|| Client::default().postgres_url(Scope::Instance));
                let pool = PgPoolOptions::new().max_connections(4).connect(&url).await?;
                let mut attempt = 1;
                loop {
                    match sqlx::query(VERSIONS).execute(&pool).await {
                        Ok(_) => break,
                        Err(error) if attempt == ENSURED => return Err(error),
                        Err(_) => attempt += 1,
                    }
                }
                Ok(pool)
            })
            .await
            .map_err(failed)
    }

    /// The version `version`, or without one the newest: rule 1.
    pub async fn get(&self, version: Option<i64>) -> Result<Version, String> {
        if version == Some(0) {
            return Ok(starter());
        }
        let row = sqlx::query("select version, script from versions where $1::bigint is null or version = $1 order by version desc limit 1").bind(version).fetch_optional(self.instance().await?).await.map_err(failed)?;
        match (row, version) {
            (Some(row), _) => Ok(Version { version: row.try_get("version").map_err(failed)?, script: row.try_get("script").map_err(failed)? }),
            (None, None) => Ok(starter()),
            (None, Some(version)) => Err(format!("there is no version {version}: `list_script_versions` lists what is kept")),
        }
    }

    /// Keep `script` as the version after `from`, and answer its number;
    /// nothing where `from` is not the newest: rules 2 and 3.
    pub async fn add(&self, from: i64, script: &str) -> Result<Option<i64>, String> {
        let mut change = self.instance().await?.begin().await.map_err(failed)?;
        let added = sqlx::query("insert into versions (version, script) select $1 + 1, $2 where coalesce((select max(version) from versions), 0) = $1 on conflict do nothing").bind(from).bind(script).execute(&mut *change).await.map_err(failed)?;
        if added.rows_affected() == 0 {
            return Ok(None);
        }
        sqlx::query("delete from versions where version <= $1").bind(from + 1 - KEPT).execute(&mut *change).await.map_err(failed)?;
        change.commit().await.map_err(failed)?;
        Ok(Some(from + 1))
    }

    /// Every version kept, the newest first.
    pub async fn list(&self) -> Result<Vec<Listed>, String> {
        let rows = sqlx::query("select version, made_at, octet_length(script)::bigint as bytes from versions order by version desc").fetch_all(self.instance().await?).await.map_err(failed)?;
        let mut listed = Vec::with_capacity(rows.len() + 1);
        for row in rows {
            listed.push(Listed { version: row.try_get("version").map_err(failed)?, made_at: Some(row.try_get("made_at").map_err(failed)?), bytes: row.try_get("bytes").map_err(failed)? });
        }
        listed.push(Listed { version: 0, made_at: None, bytes: STARTER.len() as i64 });
        Ok(listed)
    }
}

/// A database of its own for a test, on the server
/// `SWITCHBOARD_TEST_POSTGRES` names, as `postgres://user@127.0.0.1:5432`.
/// Without it, nothing: the test that asks tests nothing.
#[cfg(test)]
pub async fn fresh(what: &str) -> Option<String> {
    let url = std::env::var("SWITCHBOARD_TEST_POSTGRES").ok()?;
    let admin = PgPool::connect(&format!("{url}/postgres")).await.expect("the server");
    let name = format!("switchboard_{what}_{}", std::process::id());
    sqlx::query(sqlx::AssertSqlSafe(format!("create database {name}"))).execute(&admin).await.expect("a database");
    Some(format!("{url}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn versions_are_added_listed_and_kept() {
        let Some(url) = fresh("store").await else { return };
        let store = Store::at(url.clone());
        assert_eq!(store.get(None).await, Ok(starter()));
        assert_eq!(store.add(0, "é = 1\n").await, Ok(Some(1)));
        // Rule 2.
        assert_eq!((store.add(0, "b").await, store.add(5, "b").await), (Ok(None), Ok(None)));
        let (one, other) = tokio::join!(store.add(1, "one"), store.add(1, "other"));
        assert_eq!([one, other].iter().filter(|added| **added == Ok(Some(2))).count(), 1);
        assert_eq!(store.get(Some(1)).await.expect("kept").script, "é = 1\n");
        // Another start finds the same.
        let store = Store::at(url);
        assert_eq!(store.get(None).await.expect("kept").version, 2);
        // Rule 3.
        for from in 2..=KEPT {
            assert_eq!(store.add(from, "x").await, Ok(Some(from + 1)));
        }
        let listed = store.list().await.expect("listed");
        assert_eq!((listed.len() as i64, listed[0].version, listed[listed.len() - 2].version, listed[listed.len() - 1].version), (KEPT + 1, KEPT + 1, 2, 0));
        assert!(store.get(Some(1)).await.is_err());
        assert_eq!(store.get(Some(0)).await, Ok(starter()));
    }
}
