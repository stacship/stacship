use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            // `[changes]` as it was deployed last...
            table.json("change_settings").nullable();
        })
        .await?;
    tx.schema()
        .alter("project_jobs", |table| {
            // How many changes in a row led to this job, so that a circle ends...
            table.small_integer("depth").default(0);
        })
        .await?;
    // A run that changes something looks for the job that started it...
    tx.query("CREATE INDEX project_jobs_run_index ON project_jobs (run_id) WHERE run_id IS NOT NULL")
        .statement()
        .await?;
    // Transactions of projects' databases that have lines in the outbox there. Written before they are saved, and
    // removed once the lines are jobs, so nothing is lost when a server stops in between...
    tx.schema()
        .create("change_notes", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("xid").length(20);
            // Who made the change...
            table.text("caller");
            table.string("run_id").length(36).nullable();
            // When the worker takes care of it, if the server that made the change hasn't...
            table.timestamp("check_at").index();

            table.index(["project_id", "xid"]);
        })
        .await
}
