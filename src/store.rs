//! What is kept, in the tool's database: the active script, and the
//! versions its agent saved.
//!
//! The proxy beside the program serves it Postgres on the loopback, in
//! three scopes. One is used here: **`Instance`**, this tool's alone,
//! which goes with the tool.
//!
//! The rules:
//!
//! 1. **There is one active script.** Until one is written it is
//!    [`STARTER`], which is kept in no row.
//! 2. **A version is a copy of a script, under a name** no other has. It
//!    changes only where it is overwritten.
//! 3. **Saving says whether it overwrites, and is held to it**: a name
//!    that is there is not saved anew, and one that is not is not
//!    overwritten. Each is one statement, so of two made at once for one
//!    name, one is done.
//! 4. **At most [`MOST`] versions are kept.**

use chrono::{DateTime, Utc};
use diverge_sdk::container_proxy::inside::{Client, Scope};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row as _};
use tokio::sync::OnceCell;

/// The script before its agent writes one: rule 1.
pub const STARTER: &str = "from switchboard import Approve, Deny, Queue\n\n\ndef authorize(caller, path, request):\n    return Queue()\n";

/// How many versions there may be: rule 4.
pub const MOST: i64 = 100;

/// How long a version's name may be, in characters.
const NAME: usize = 100;

/// How many times making the tables is tried.
const ENSURED: u32 = 3;

/// The active script, in the one row there may be: rule 1.
const ACTIVE: &str = "create table if not exists active (one boolean primary key default true check (one), script text not null)";

/// The versions: rule 2.
const SAVED: &str = "create table if not exists saved (version text primary key, script text not null, saved_at timestamptz not null default now())";

/// A version, without its text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Listed {
    /// Its name.
    pub version: String,
    /// When it was saved last.
    pub saved_at: DateTime<Utc>,
    /// How large it is.
    pub bytes: i64,
    /// Whether the active script is the same as it.
    pub same_as_active: bool,
}

/// What a database's failure says.
fn failed(error: sqlx::Error) -> String {
    format!("the database could not be used: {error}")
}

/// What is said of a version that is not there.
fn absent(version: &str) -> String {
    format!("there is no version {version:?}: `list_script_versions` lists them")
}

/// Whether `version` may be a version's name.
fn named(version: &str) -> Result<(), String> {
    match (1..=NAME).contains(&version.chars().count()) && !version.chars().any(char::is_control) && !version.trim().is_empty() {
        true => Ok(()),
        false => Err(format!("a version's name is 1 to {NAME} characters, on one line")),
    }
}

/// The pool, made and its tables ensured on first use. A failure leaves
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
                for table in [ACTIVE, SAVED] {
                    let mut attempt = 1;
                    loop {
                        match sqlx::query(table).execute(&pool).await {
                            Ok(_) => break,
                            Err(error) if attempt == ENSURED => return Err(error),
                            Err(_) => attempt += 1,
                        }
                    }
                }
                Ok(pool)
            })
            .await
            .map_err(failed)
    }

    /// The active script: rule 1.
    pub async fn active(&self) -> Result<String, String> {
        let kept: Option<String> = sqlx::query_scalar("select script from active").fetch_optional(self.instance().await?).await.map_err(failed)?;
        Ok(kept.unwrap_or_else(|| STARTER.to_string()))
    }

    /// Make `script` the active one.
    pub async fn activate(&self, script: &str) -> Result<(), String> {
        sqlx::query("insert into active (script) values ($1) on conflict (one) do update set script = excluded.script").bind(script).execute(self.instance().await?).await.map_err(failed)?;
        Ok(())
    }

    /// Save `script` as `version`: rules 2 to 4.
    pub async fn save(&self, version: &str, script: &str, overwrite: bool) -> Result<(), String> {
        named(version)?;
        let instance = self.instance().await?;
        let statement = match overwrite {
            true => "update saved set script = $2, saved_at = now() where version = $1 and $3 > 0",
            false => "insert into saved (version, script) select $1, $2 where (select count(*) from saved) < $3 on conflict do nothing",
        };
        if sqlx::query(statement).bind(version).bind(script).bind(MOST).execute(instance).await.map_err(failed)?.rows_affected() == 1 {
            return Ok(());
        }
        Err(match (overwrite, self.load(version).await?) {
            (true, _) => format!("there is no version {version:?} to overwrite. Nothing was saved"),
            (false, Some(_)) => format!("there is a version {version:?} already, and `overwrite` is false. Nothing was saved"),
            (false, None) => format!("there are {MOST} versions, which is the most: delete one first. Nothing was saved"),
        })
    }

    /// The script saved as `version`, if there is one.
    async fn load(&self, version: &str) -> Result<Option<String>, String> {
        sqlx::query_scalar("select script from saved where version = $1").bind(version).fetch_optional(self.instance().await?).await.map_err(failed)
    }

    /// The script saved as `version`.
    pub async fn saved(&self, version: &str) -> Result<String, String> {
        named(version)?;
        self.load(version).await?.ok_or_else(|| absent(version))
    }

    /// Delete `version`.
    pub async fn delete(&self, version: &str) -> Result<(), String> {
        named(version)?;
        match sqlx::query("delete from saved where version = $1").bind(version).execute(self.instance().await?).await.map_err(failed)?.rows_affected() {
            0 => Err(absent(version)),
            _ => Ok(()),
        }
    }

    /// Every version, the last saved first.
    pub async fn list(&self) -> Result<Vec<Listed>, String> {
        let rows = sqlx::query("select version, saved_at, octet_length(script)::bigint as bytes, script = coalesce((select script from active), $1) as same from saved order by saved_at desc, version").bind(STARTER).fetch_all(self.instance().await?).await.map_err(failed)?;
        rows.iter().map(|row| Ok(Listed { version: row.try_get("version").map_err(failed)?, saved_at: row.try_get("saved_at").map_err(failed)?, bytes: row.try_get("bytes").map_err(failed)?, same_as_active: row.try_get("same").map_err(failed)? })).collect()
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

    #[test]
    fn a_name_is_one_line() {
        assert!(named("v1").is_ok() && named("before the big é change").is_ok() && named(&"é".repeat(NAME)).is_ok());
        for wrong in ["", "  ", "a\nb", "a\0", &"x".repeat(NAME + 1)] {
            assert!(named(wrong).is_err(), "{wrong:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn versions_are_saved_loaded_and_deleted() {
        let Some(url) = fresh("store").await else { return };
        let store = Store::at(url.clone());
        // Rule 1.
        assert_eq!(store.active().await.as_deref(), Ok(STARTER));
        assert_eq!(store.save("first", STARTER, false).await, Ok(()));
        assert!(store.list().await.expect("listed")[0].same_as_active);
        store.activate("é = 1\n").await.expect("kept");
        store.activate("é = 2\n").await.expect("kept");
        // Rule 2.
        assert_eq!((store.active().await.as_deref(), store.saved("first").await.as_deref()), (Ok("é = 2\n"), Ok(STARTER)));
        // Rule 3, all four.
        assert!(store.save("first", "x", false).await.expect_err("there").contains("already"));
        assert!(store.save("second", "x", true).await.expect_err("not there").contains("to overwrite"));
        assert_eq!(store.saved("first").await.as_deref(), Ok(STARTER));
        assert_eq!(store.save("first", "é = 2\n", true).await, Ok(()));
        assert!(store.saved("second").await.is_err() && store.saved("First").await.is_err());
        let (one, other) = tokio::join!(store.save("second", "one", false), store.save("second", "other", false));
        assert_eq!([&one, &other].iter().filter(|saved| saved.is_ok()).count(), 1, "{one:?} {other:?}");
        // Another start finds the same.
        let store = Store::at(url);
        assert_eq!((store.active().await.as_deref(), store.saved("first").await.as_deref()), (Ok("é = 2\n"), Ok("é = 2\n")));
        let listed = store.list().await.expect("listed");
        assert_eq!(listed.iter().map(|one| (one.version.as_str(), one.same_as_active)).collect::<Vec<_>>(), [("second", false), ("first", true)]);
        assert_eq!(listed[1].bytes, 7);
        assert_eq!(store.delete("second").await, Ok(()));
        assert!(store.delete("second").await.expect_err("gone").contains("no version"));
        assert_eq!(store.active().await.as_deref(), Ok("é = 2\n"));
        // Rule 4.
        for number in 1..MOST {
            assert_eq!(store.save(&format!("{number}"), "x", false).await, Ok(()));
        }
        assert!(store.save("more", "x", false).await.expect_err("full").contains("delete one first"));
        assert!(store.save("first", "x", false).await.expect_err("there").contains("already"));
        assert_eq!(store.save("first", "x", true).await, Ok(()));
        store.delete("1").await.expect("deleted");
        assert_eq!(store.save("more", "x", false).await, Ok(()));
        assert_eq!(store.list().await.expect("listed").len() as i64, MOST);
    }
}
