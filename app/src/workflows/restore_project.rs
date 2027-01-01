use laravel::container::Inject;
use laravel::queue::Queueable;
use laravel::time::ToSpan;
use laravel::workflow::{self, Run, workflow};

use crate::services::provisioning::ProjectServer;
use crate::services::restores::{self, Restoring};

/// Brings back a copy of a project's database: restores it next to the project's own, stops the project, copies what is
/// there now, switches, and lets the project go on. If something fails before the switch, the project stays as it was.
#[derive(Queueable)]
pub struct RestoreProject {
    pub restore_id: u64,
}

// Next to runs, because it can take minutes, and the other queue does one job after the other...
#[workflow(name = "projects.restore", queue = "runs")]
impl RestoreProject {
    async fn handle(self, run: &Run, server: Inject<ProjectServer>) -> laravel::Result<()> {
        let missing = match Box::pin(self.restore(run, &server)).await {
            Ok(missing) => missing,
            Err(error) => {
                // The server's log has the reason. The person gets the part that is about their own tables...
                run.step("report it", async {
                    laravel::report(laravel::Error::msg(format!("restore {}: {error:#}", self.restore_id)));
                    Ok(())
                })
                .await?;
                if !run
                    .step("see whether it's still there", restores::is_there(self.restore_id))
                    .await?
                {
                    return Ok(());
                }
                let has_switched = run
                    .step("see whether it has switched", async {
                        Restoring::load(&server, self.restore_id).await?.has_switched().await
                    })
                    .tries(20)
                    .backoff([10.seconds(), 1.minutes(), 10.minutes()])
                    .await?;
                if !has_switched {
                    run.step("leave it as it was", async {
                        Restoring::load(&server, self.restore_id).await?.give_up().await
                    })
                    .tries(20)
                    .backoff([10.seconds(), 1.minutes(), 10.minutes()])
                    .await?;

                    return Ok(());
                }
                0
            }
        };
        run.step("let it go on", async {
            Restoring::load(&server, self.restore_id).await?.finish(missing).await
        })
        .tries(20)
        .backoff([1.seconds(), 10.seconds(), 1.minutes(), 10.minutes()])
        .await
    }
}

impl RestoreProject {
    async fn restore(&self, run: &Run, server: &ProjectServer) -> laravel::Result<i32> {
        run.step("prepare the new database", async {
            Restoring::load(server, self.restore_id).await?.prepare().await
        })
        .tries(2)
        // Together they fit into the hour that a worker gives the whole...
        .timeout(20.minutes())
        .await?;
        run.step("stop the project", async {
            if Restoring::load(server, self.restore_id).await?.stop().await? {
                return Ok(());
            }
            Err(workflow::fatal(laravel::Error::msg(
                "the project was deleted or suspended meanwhile",
            )))
        })
        .await?;
        run.step("keep what was there", async {
            Restoring::load(server, self.restore_id)
                .await?
                .keep_what_was_there()
                .await
        })
        .timeout(5.minutes())
        .backoff([1.seconds(), 10.seconds()])
        .await?;
        let missing = run
            .step("compare the files", async {
                Restoring::load(server, self.restore_id).await?.compare_files().await
            })
            .backoff([1.seconds(), 10.seconds()])
            .await?;
        run.step("switch", async {
            Restoring::load(server, self.restore_id).await?.switch().await
        })
        .backoff([1.seconds(), 10.seconds()])
        .await?;

        Ok(missing)
    }
}
