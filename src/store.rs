//! What is kept, in the tool's database: the draft, the versions its
//! agent saved, which of them is the handler, and the requests that wait.
//!
//! The proxy beside the program serves it Postgres on the loopback, in
//! three scopes. One is used here: **`Instance`**, this tool's alone,
//! which goes with the tool.
//!
//! The rules:
//!
//! 1. **There is one draft**, the script its agent works on. Until one is
//!    written it is [`STARTER`], which is kept in no row.
//! 2. **A version is a copy of a script, under a name** no other has. It
//!    changes only where it is overwritten.
//! 3. **Saving says whether it overwrites, and is held to it**: a name
//!    that is there is not saved anew, and one that is not is not
//!    overwritten. Each is one statement, so of two made at once for one
//!    name, one is done.
//! 4. **At most [`MOST`] versions are kept.**
//! 5. **The handler is a version, or there is none.** For as long as a
//!    version is the handler, it is neither overwritten nor deleted: what
//!    handles requests changes by choosing another, and by nothing else.
//! 6. **A request is of one start.** Who waits for its answer is on a
//!    connection to this program, so a start deletes what is there: see
//!    [`queue`](crate::queue).

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::container_proxy::inside::{Client, Scope, role_name};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row as _};
use tokio::sync::{Mutex, OnceCell};

/// The script before its agent writes one: rule 1.
pub const STARTER: &str = "from switchboard import Approve, Deny, Forward, Queue\n\n\ndef authorize(caller, path, request):\n    return Queue()\n";

/// How many versions there may be: rule 4.
pub const MOST: i64 = 100;

/// How long a version's name may be, in characters.
const NAME: usize = 100;

/// How many times making the tables is tried.
const ENSURED: u32 = 3;

/// The draft, in the one row there may be: rule 1.
const DRAFT: &str = "create table if not exists draft (one boolean primary key default true check (one), script text not null)";

/// The versions: rule 2.
const SAVED: &str = "create table if not exists saved (version text primary key, script text not null, saved_at timestamptz not null default now())";

/// Which version is the handler, in the one row there may be: rule 5. The
/// database itself lets no version go that is named here.
const HANDLER: &str = "create table if not exists handler (one boolean primary key default true check (one), version text not null references saved (version), timeout_seconds bigint not null)";

/// The requests: rule 6. One with no `queued_at` is not in the queue. An id
/// is never another request's, whatever start it is of.
const REQUESTS: [&str; 4] = [
    "create table if not exists requests (id bigint generated always as identity primary key, arrived_at timestamptz not null, queued_at timestamptz, caller json not null, path text not null, justification text, request json not null, error text)",
    "create schema if not exists agent",
    "create or replace view agent.requests with (security_barrier) as select id, arrived_at, queued_at, caller, path, justification, request, error from public.requests where queued_at is not null",
    "delete from requests",
];

/// The role the agent's own SQL runs as: see [`query`](crate::query).
const READER: &str = "reader";

/// A version, without its text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Listed {
    /// Its name.
    pub version: String,
    /// When it was saved last.
    pub saved_at: DateTime<Utc>,
    /// How large it is.
    pub bytes: i64,
    /// Whether the draft is the same as it.
    pub same_as_draft: bool,
    /// Whether it is the handler.
    pub handler: bool,
    /// The handler's time limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<i64>,
}

/// What a database's failure says.
pub fn failed(error: sqlx::Error) -> String {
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

/// The handler's script, and its time limit.
pub type Handler = (Arc<str>, Duration);

/// The pool, made and its tables ensured on first use. A failure leaves
/// nothing behind, so the next use tries again.
#[derive(Default)]
pub struct Store {
    /// Where the database is, where it is not the proxy's.
    at: Option<String>,
    instance: OnceCell<PgPool>,
    /// The handler, once it was read, and until it is changed: every request
    /// asks for it, and nothing else changes what the database holds.
    handler: Mutex<Option<Option<Handler>>>,
}

impl Store {
    /// A store on the database at `url`, and not on the proxy's.
    #[cfg(test)]
    pub fn at(url: String) -> Store {
        Store { at: Some(url), ..Store::default() }
    }

    /// Where a test's is.
    #[cfg(all(test, target_os = "linux"))]
    pub fn url(&self) -> Option<String> {
        self.at.clone()
    }

    /// This tool's database.
    pub async fn instance(&self) -> Result<&PgPool, String> {
        self.instance
            .get_or_try_init(|| async {
                let url = self.at.clone().unwrap_or_else(|| Client::default().postgres_url(Scope::Instance));
                let pool = PgPoolOptions::new().max_connections(4).connect(&url).await?;
                for table in [DRAFT, SAVED, HANDLER].into_iter().chain(REQUESTS) {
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

    /// Where the agent's own SQL is run, and its role's name in the database.
    pub fn reader(&self, registered: &Request) -> Result<(String, String), String> {
        match &self.at {
            None => Ok((Client::default().postgres_url_as(Scope::Instance, READER), role_name(registered, Scope::Instance, READER).map_err(|error| error.to_string())?)),
            // A test's, whose role is made by `fresh`.
            Some(url) => Ok((url.replace("//test@", "//switchboard_reader@"), "switchboard_reader".to_string())),
        }
    }

    /// The draft: rule 1.
    pub async fn draft(&self) -> Result<String, String> {
        let kept: Option<String> = sqlx::query_scalar("select script from draft").fetch_optional(self.instance().await?).await.map_err(failed)?;
        Ok(kept.unwrap_or_else(|| STARTER.to_string()))
    }

    /// Make `script` the draft.
    pub async fn redraft(&self, script: &str) -> Result<(), String> {
        sqlx::query("insert into draft (script) values ($1) on conflict (one) do update set script = excluded.script").bind(script).execute(self.instance().await?).await.map_err(failed)?;
        Ok(())
    }

    /// Save `script` as `version`: rules 2 to 4.
    pub async fn save(&self, version: &str, script: &str, overwrite: bool) -> Result<(), String> {
        named(version)?;
        let instance = self.instance().await?;
        let statement = match overwrite {
            true => "update saved set script = $2, saved_at = now() where version = $1 and $3 > 0 and not exists (select from handler where handler.version = $1)",
            false => "insert into saved (version, script) select $1, $2 where (select count(*) from saved) < $3 on conflict do nothing",
        };
        if sqlx::query(statement).bind(version).bind(script).bind(MOST).execute(instance).await.map_err(failed)?.rows_affected() == 1 {
            return Ok(());
        }
        Err(match (overwrite, self.load(version).await?) {
            (true, Some(_)) => format!("the version {version:?} is the handler, and is not overwritten while it is: save under another name, and make that the handler with `set_handler`. Nothing was saved"),
            (true, None) => format!("there is no version {version:?} to overwrite. Nothing was saved"),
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

    /// Delete `version`: rule 5.
    pub async fn delete(&self, version: &str) -> Result<(), String> {
        named(version)?;
        let deleted = sqlx::query("delete from saved where version = $1 and not exists (select from handler where handler.version = $1)").bind(version).execute(self.instance().await?).await.map_err(failed)?;
        if deleted.rows_affected() == 1 {
            return Ok(());
        }
        Err(match self.load(version).await? {
            Some(_) => format!("the version {version:?} is the handler, and is not deleted while it is: use `set_handler` or `clear_handler` first"),
            None => absent(version),
        })
    }

    /// The handler's script and its time limit, if there is a handler.
    pub async fn handler(&self) -> Result<Option<Handler>, String> {
        let mut known = self.handler.lock().await;
        if let Some(handler) = known.as_ref() {
            return Ok(handler.clone());
        }
        let handler: Option<(String, i64)> = sqlx::query_as("select script, timeout_seconds from handler join saved using (version)").fetch_optional(self.instance().await?).await.map_err(failed)?;
        let handler = handler.map(|(script, seconds)| (Arc::from(script), Duration::from_secs(seconds as u64)));
        Ok(known.insert(handler).clone())
    }

    /// Make `version` the handler, which may take `limit`, and answer which
    /// one was.
    pub async fn handle(&self, version: &str, limit: Duration) -> Result<Option<String>, String> {
        named(version)?;
        let instance = self.instance().await?;
        // Held until it is changed, and read anew after, even where that failed.
        let mut known = self.handler.lock().await;
        *known = None;
        let before = sqlx::query_scalar("select version from handler").fetch_optional(instance).await.map_err(failed)?;
        let set = sqlx::query("insert into handler (version, timeout_seconds) select version, $2 from saved where version = $1 on conflict (one) do update set version = excluded.version, timeout_seconds = excluded.timeout_seconds").bind(version).bind(limit.as_secs() as i64).execute(instance).await.map_err(failed)?;
        match set.rows_affected() {
            0 => Err(absent(version)),
            _ => Ok(before),
        }
    }

    /// Leave no handler, and answer which version was.
    pub async fn unhandle(&self) -> Result<String, String> {
        let mut known = self.handler.lock().await;
        *known = None;
        let was: Option<String> = sqlx::query_scalar("delete from handler returning version").fetch_optional(self.instance().await?).await.map_err(failed)?;
        was.ok_or_else(|| "there is no handler".to_string())
    }

    /// Every version, the last saved first.
    pub async fn list(&self) -> Result<Vec<Listed>, String> {
        let rows = sqlx::query("select version, saved_at, octet_length(script)::bigint as bytes, script = coalesce((select script from draft), $1) as same, (select timeout_seconds from handler where handler.version = saved.version) as timeout_seconds from saved order by saved_at desc, version").bind(STARTER).fetch_all(self.instance().await?).await.map_err(failed)?;
        rows.iter().map(|row| {
            let timeout_seconds: Option<i64> = row.try_get("timeout_seconds").map_err(failed)?;
            Ok(Listed { version: row.try_get("version").map_err(failed)?, saved_at: row.try_get("saved_at").map_err(failed)?, bytes: row.try_get("bytes").map_err(failed)?, same_as_draft: row.try_get("same").map_err(failed)?, handler: timeout_seconds.is_some(), timeout_seconds })
        }).collect()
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
    let _ = sqlx::query("create role switchboard_reader login").execute(&admin).await;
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
        assert_eq!(store.draft().await.as_deref(), Ok(STARTER));
        assert_eq!(store.save("first", STARTER, false).await, Ok(()));
        assert!(store.list().await.expect("listed")[0].same_as_draft);
        store.redraft("é = 1\n").await.expect("kept");
        store.redraft("é = 2\n").await.expect("kept");
        // Rule 2.
        assert_eq!((store.draft().await.as_deref(), store.saved("first").await.as_deref()), (Ok("é = 2\n"), Ok(STARTER)));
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
        assert_eq!((store.draft().await.as_deref(), store.saved("first").await.as_deref()), (Ok("é = 2\n"), Ok("é = 2\n")));
        let listed = store.list().await.expect("listed");
        assert_eq!(listed.iter().map(|one| (one.version.as_str(), one.same_as_draft)).collect::<Vec<_>>(), [("second", false), ("first", true)]);
        assert_eq!(listed[1].bytes, 7);
        assert_eq!(store.delete("second").await, Ok(()));
        assert!(store.delete("second").await.expect_err("gone").contains("no version"));
        assert_eq!(store.draft().await.as_deref(), Ok("é = 2\n"));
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

    #[tokio::test(flavor = "multi_thread")]
    async fn the_handler_is_held() {
        let Some(url) = fresh("handler").await else { return };
        let store = Store::at(url.clone());
        assert!(store.handle("v1", Duration::from_secs(5)).await.expect_err("not there").contains("no version"));
        assert!(store.unhandle().await.is_err());
        for version in ["v1", "v2"] {
            store.save(version, version, false).await.expect("saved");
        }
        assert_eq!(store.handle("v1", Duration::from_secs(5)).await, Ok(None));
        assert_eq!(store.handler().await, Ok(Some((Arc::from("v1"), Duration::from_secs(5)))));
        assert_eq!(store.handle("v1", Duration::from_secs(7)).await, Ok(Some("v1".to_string())));
        assert_eq!(store.list().await.expect("listed").iter().map(|one| one.timeout_seconds).collect::<Vec<_>>(), [None, Some(7)]);
        // Neither overwritten nor deleted, here or at another start.
        let store = Store::at(url);
        assert!(store.save("v1", "x", true).await.expect_err("held").contains("is the handler"));
        assert!(store.save("v1", "x", false).await.expect_err("there").contains("already"));
        assert!(store.delete("v1").await.expect_err("held").contains("is the handler"));
        assert_eq!(store.saved("v1").await.as_deref(), Ok("v1"));
        // The database holds it by itself.
        assert!(sqlx::query("delete from saved").execute(store.instance().await.expect("the database")).await.is_err());
        // One that is not there takes nobody's place.
        assert!(store.handle("v3", Duration::from_secs(5)).await.is_err());
        let handlers = async || store.list().await.expect("listed").into_iter().filter(|one| one.handler).map(|one| one.version).collect::<Vec<_>>();
        assert_eq!(handlers().await, ["v1"]);
        // Another in its place, and it is let go.
        assert_eq!((store.handle("v2", Duration::from_secs(5)).await, store.handle("v2", Duration::from_secs(5)).await), (Ok(Some("v1".to_string())), Ok(Some("v2".to_string()))));
        assert_eq!(handlers().await, ["v2"]);
        assert_eq!((store.save("v1", "x", true).await, store.delete("v1").await), (Ok(()), Ok(())));
        assert!(store.delete("v2").await.is_err());
        assert_eq!(store.unhandle().await.as_deref(), Ok("v2"));
        assert_eq!((handlers().await.len(), store.handler().await, store.delete("v2").await), (0, Ok(None), Ok(())));
    }
}
