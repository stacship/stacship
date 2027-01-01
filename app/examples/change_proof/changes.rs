//! A change and its job, in two databases and without losing or doubling one.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use app::services::project_database::{Caller, ProjectDatabase};
use futures_util::future::try_join_all;
use laravel::console::{Console, clap};
use laravel::db::{self, Transaction};
use serde_json::{Value, json};

use crate::open;

static REACHED: AtomicU32 = AtomicU32::new(0);

/// Die here if the script says so, at the given time that this place is reached.
fn crash(place: &str) {
    if std::env::var("CRASH_AT").is_ok_and(|at| at == place) && REACHED.fetch_add(1, Ordering::Relaxed) == 20 {
        std::process::abort();
    }
}

/// Make a change as `caller`. If it wrote to the outbox, its lines become jobs.
pub async fn change<F>(database: &ProjectDatabase, project_id: u64, caller: &Caller, work: F) -> laravel::Result<()>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<()>,
{
    let changed = database
        .run(caller, async |tx| {
            work(tx).await?;
            // Triggers that wait for the end can still write lines...
            tx.query("SET CONSTRAINTS ALL IMMEDIATE").unprepared().await?;
            let changed = tx
                .query("SELECT proof_work.changed()")
                .scalar::<Option<String>>()
                .await?
                .flatten();
            if let Some(xid) = &changed {
                crash("change");
                let caller = serde_json::to_string(caller)?;
                db::query!("INSERT INTO proof_notes (project_id, xid, caller) VALUES ({project_id}, {xid}, {caller})")
                    .insert()
                    .await?;
                crash("note");
            }

            Ok(changed)
        })
        .await?;
    // As if every server stopped right after its change, so that the timer has to do everything...
    if let Some(xid) = changed.filter(|_| std::env::var_os("ONLY_TIMER").is_none()) {
        crash("commit");
        drain(database, project_id, &xid).await?;
    }

    Ok(())
}

/// Turn the lines of a transaction into jobs. Safe to repeat, and to do twice at once.
async fn drain(database: &ProjectDatabase, project_id: u64, xid: &str) -> laravel::Result<bool> {
    let (is_over, lines) = database
        .read(&Caller::Service, async |tx| {
            tx.query("SET LOCAL ROLE NONE").unprepared().await?;
            let status = "SELECT pg_xact_status($1::text::xid8) IS DISTINCT FROM 'in progress'";
            let lines = "SELECT coalesce(jsonb_agg(jsonb_build_object('id', id, 'rule', rule, 'source', source, 'keys', keys)), '[]')::text
                 FROM proof_work.outbox WHERE xid = $1::text::xid8";
            // First whether it's over, and then its lines. A single query sees the lines as they were when it began, so
            // a transaction that ends meanwhile would seem to have none...
            let is_over = tx.query(status).bind(xid).scalar::<bool>().await? == Some(true);
            let lines = tx.query(lines).bind(xid).scalar::<String>().await?;

            Ok((is_over, lines.unwrap_or_default()))
        })
        .await?;
    if !is_over {
        return Ok(false);
    }

    let has_lines = lines != "[]";
    if has_lines {
        db::transaction(async |tx| {
            tx.query(
                "INSERT INTO proof_jobs (project_id, name, input, source, caller)
                 SELECT $1, l ->> 'rule', l ->> 'keys', (l ->> 'id')::uuid,
                     (SELECT caller FROM proof_notes WHERE project_id = $1 AND xid = $3 LIMIT 1)
                 FROM jsonb_array_elements($2::text::jsonb) l WHERE l ->> 'rule' <> 'live' ON CONFLICT (source) DO NOTHING",
            )
            .bind(project_id)
            .bind(lines.as_str())
            .bind(xid)
            .insert()
            .await?;
            tx.query(
                "INSERT INTO proof_feed (project_id, source, keys)
                 SELECT $1, l ->> 'source', l ->> 'keys' FROM jsonb_array_elements($2::text::jsonb) l WHERE l ->> 'rule' = 'live'",
            )
            .bind(project_id)
            .bind(lines.as_str())
            .insert()
            .await?;

            Ok(())
        })
        .await?;
        crash("jobs");
        database
            .run(&Caller::Service, async |tx| {
                tx.query("SET LOCAL ROLE NONE").unprepared().await?;
                tx.query("DELETE FROM proof_work.outbox WHERE xid = $1::text::xid8")
                    .bind(xid)
                    .delete()
                    .await?;

                Ok(())
            })
            .await?;
        crash("lines");
    }
    db::query!("DELETE FROM proof_notes WHERE project_id = {project_id} AND xid = {xid}")
        .delete()
        .await?;

    Ok(true)
}

/// Add photos, several at once. Every fifth change fails after it wrote its line.
#[derive(clap::Parser)]
#[command(name = "proof:write")]
pub struct Write {
    #[arg(long, default_value_t = 1)]
    writers: usize,
    #[arg(long, default_value_t = 100)]
    count: usize,
    /// Also look at every note all the time, like a timer that is far too fast.
    #[arg(long)]
    timer: bool,
}

#[laravel::console::command]
impl Write {
    async fn handle(self) -> laravel::Result<()> {
        let database = open(1).await?;
        let is_timed = self.timer;
        let timer = async move {
            if is_timed {
                loop {
                    drain_all().await?;
                }
            }

            std::future::pending::<laravel::Result<()>>().await
        };
        let writers = try_join_all((0..self.writers).map(async |writer| {
            let caller = crate::user(&format!("user-{writer}"));
            for number in 0..self.count {
                let changed = change(&database, 1, &caller, async |tx| {
                    tx.query("INSERT INTO photos (owner, body) VALUES (auth.user_id(), $1)")
                        .bind(if number % 5 == 4 { "undone" } else { "kept" })
                        .insert()
                        .await?;
                    if number % 5 == 4 {
                        tx.query("SELECT 1 / 0").select_one().await?;
                    }

                    Ok(())
                })
                .await;
                assert_eq!(changed.is_err(), number % 5 == 4, "{changed:?}");
            }

            Ok::<_, laravel::Error>(())
        }));

        tokio::select! {
            written = writers => written.map(drop),
            failed = timer => failed,
        }
    }
}

/// What the timer does with notes that were left behind.
#[laravel::console::command("proof:recover")]
pub async fn recover(console: &mut Console) -> laravel::Result<()> {
    console.line(drain_all().await?.to_string());

    Ok(())
}

async fn drain_all() -> laravel::Result<usize> {
    let database = open(1).await?;
    let notes = db::query!("SELECT project_id, xid FROM proof_notes ORDER BY id")
        .select()
        .await?;
    for note in &notes {
        drain(&database, note.try_get("project_id")?, &note.try_get::<String>("xid")?).await?;
    }

    Ok(notes.len())
}

/// What the outbox costs a write.
#[laravel::console::command("proof:cost")]
pub async fn cost(console: &mut Console) -> laravel::Result<()> {
    const ROUNDS: usize = 40;
    const EACH: usize = 50;
    let (database, caller) = (open(1).await?, crate::user("user-0"));
    let insert = |table: &'static str| {
        let sql = format!("INSERT INTO {table} (owner, body) VALUES (auth.user_id(), 'x')");
        async move |tx: &mut Transaction<'_>| {
            tx.query(db::AssertSqlSafe(sql)).insert().await?;

            Ok(())
        }
    };
    let mut times = [const { Vec::new() }; 4];
    // In turns, so that whatever else the computer does hits all of them...
    for _ in 0..ROUNDS {
        for (kind, times) in times.iter_mut().enumerate() {
            for _ in 0..EACH {
                let start = Instant::now();
                match kind {
                    0 => database.run(&caller, insert("plain")).await?,
                    1 => change(&database, 1, &caller, insert("plain")).await?,
                    2 => change(&database, 1, &caller, insert("photos")).await?,
                    _ => change(&database, 1, &caller, insert("messages")).await?,
                }
                times.push(start.elapsed());
            }
        }
    }
    let results: Vec<Value> = ["as today", "with the check", "with a job", "with a live update"]
        .iter()
        .zip(&mut times)
        .map(|(name, times)| {
            times.sort_unstable();
            json!([name, ms(times[times.len() / 2]), ms(times[times.len() * 95 / 100])])
        })
        .collect();
    for result in results {
        console.line(format!(
            "{}: {} ms, 95% under {} ms",
            result[0].as_str().unwrap_or_default(),
            result[1],
            result[2]
        ));
    }

    Ok(())
}

pub fn ms(time: Duration) -> f64 {
    (time.as_secs_f64() * 100_000.0).round() / 100.0
}
