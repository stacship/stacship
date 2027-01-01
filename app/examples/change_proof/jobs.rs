//! The queue: how many jobs a second, and whether a busy project holds up a quiet one.

use std::sync::Arc;
use std::time::{Duration, Instant};

use laravel::console::{Console, clap};
use laravel::db;
use laravel::http::client::reqwest::Client;
use tokio::sync::{Notify, Semaphore};

use crate::changes::ms;

const AT_ONCE: usize = 32;
const PER_PROJECT: i64 = 10;
/// Slots that only a project without a running job gets.
const RESERVED: i64 = 4;
const PACE: Duration = Duration::from_millis(250);

/// Take due jobs: of each project its most urgent ones, as many as it may still run, and in turns. As an array, because
/// Postgres would otherwise read every job to find the few that it takes.
async fn claim(free: usize) -> laravel::Result<Vec<(i64, String)>> {
    let free = i64::try_from(free)?;
    let rows = db::query!(
        "WITH RECURSIVE waiting AS (
             (SELECT project_id FROM proof_jobs WHERE status = 'queued' ORDER BY project_id LIMIT 1)
             UNION ALL
             SELECT (SELECT j.project_id FROM proof_jobs j WHERE j.status = 'queued' AND j.project_id > w.project_id
                 ORDER BY j.project_id LIMIT 1) FROM waiting w WHERE w.project_id IS NOT NULL
         ), due AS (
             SELECT d.id, p.running + d.place AS place FROM waiting w,
             LATERAL (SELECT count(*) AS running FROM proof_jobs r WHERE r.project_id = w.project_id AND r.status = 'running') p,
             LATERAL (SELECT j.id, row_number() OVER (ORDER BY j.priority DESC, j.run_at) AS place FROM (
                 SELECT id, priority, run_at FROM proof_jobs
                 WHERE project_id = w.project_id AND status = 'queued' AND run_at <= now()
                 ORDER BY priority DESC, run_at LIMIT greatest({PER_PROJECT} - p.running, 0)
             ) j) d WHERE w.project_id IS NOT NULL
         ), next AS (
             SELECT id FROM (SELECT id, place, row_number() OVER (ORDER BY place, id) AS turn FROM due) t
             WHERE turn <= {free} AND (place = 1 OR turn <= {free} - {RESERVED})
         )
         UPDATE proof_jobs SET status = 'running', attempts = attempts + 1, started_at = clock_timestamp(),
             lease_until = now() + interval '90 seconds'
         WHERE id IN (SELECT id FROM proof_jobs WHERE id = ANY (ARRAY(SELECT id FROM next)) AND status = 'queued' FOR UPDATE SKIP LOCKED)
         RETURNING id, coalesce(input, '0') AS input"
    )
    .select()
    .await?;

    rows.iter()
        .map(|row| Ok((row.try_get("id")?, row.try_get("input")?)))
        .collect()
}

async fn finish(id: i64) -> laravel::Result<()> {
    db::query!(
        "WITH done AS (UPDATE proof_jobs SET status = 'succeeded', finished_at = clock_timestamp(), lease_until = NULL
             WHERE id = {id} AND status = 'running' RETURNING id, started_at)
         INSERT INTO proof_attempts (job_id, started_at, finished_at) SELECT id, started_at, clock_timestamp() FROM done"
    )
    .insert()
    .await?;

    Ok(())
}

/// Deliver jobs until none are due, or for some seconds.
#[derive(clap::Parser)]
#[command(name = "proof:deliver")]
pub struct Deliver {
    address: String,
    #[arg(long, default_value_t = 60)]
    seconds: u64,
}

#[laravel::console::command]
impl Deliver {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let (client, slots, freed) = (
            Client::new(),
            Arc::new(Semaphore::new(AT_ONCE)),
            Arc::new(Notify::new()),
        );
        let (start, mut claims, mut done) = (Instant::now(), Vec::new(), 0);
        while start.elapsed() < Duration::from_secs(self.seconds) {
            let asked = Instant::now();
            let ids = claim(slots.available_permits()).await?;
            claims.push(asked.elapsed());
            done += ids.len();
            let found = ids.len();
            for (id, input) in ids {
                let slot = Arc::clone(&slots).acquire_owned().await?;
                let (client, address, freed) = (client.clone(), self.address.clone(), Arc::clone(&freed));
                laravel::task::spawn(async move {
                    let answer = client.post(format!("{address}/api/proof/work/{input}")).send().await;
                    assert!(
                        answer.is_ok_and(|answer| answer.status().is_success()),
                        "job {id} wasn't delivered"
                    );
                    if let Err(error) = finish(id).await {
                        eprintln!("{error:#}");
                    }
                    drop(slot);
                    freed.notify_one();
                });
            }
            if found == 0 && slots.available_permits() == AT_ONCE {
                let left =
                    db::query!("SELECT EXISTS (SELECT FROM proof_jobs WHERE status = 'queued' AND run_at <= now())")
                        .scalar::<bool>()
                        .await?;
                if left != Some(true) {
                    break;
                }
            }
            // Whichever comes first...
            let _ = tokio::time::timeout(PACE, freed.notified()).await;
        }
        let took = start.elapsed();
        claims.sort_unstable();
        console.line(format!(
            "{done} jobs in {:.1} s, {:.0} a second. Claiming took {} ms, 95% under {} ms",
            took.as_secs_f64(),
            f64::from(u32::try_from(done)?) / took.as_secs_f64(),
            ms(claims[claims.len() / 2]),
            ms(claims[claims.len() * 95 / 100])
        ));

        Ok(())
    }
}
