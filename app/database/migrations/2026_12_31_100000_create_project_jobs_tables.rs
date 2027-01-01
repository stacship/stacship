use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            // `[jobs]` as it was deployed last...
            table.json("job_settings").nullable();
            // Signs what the customer's server gets. The old one does too for a day after it's replaced...
            table.text("job_secret").nullable();
            table.text("old_job_secret").nullable();
            table.timestamp("old_job_secret_until").nullable();
        })
        .await?;
    // The framework has a table `jobs` of its own...
    tx.schema()
        .create("project_jobs", |table| {
            // Starts with the time it was made...
            table.string("id").length(36).primary();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            // One of `[jobs]`, or an agent...
            table.string("name").length(60);
            table.text("input");
            // Whose permissions an agent gets...
            table.text("caller");
            table.string("user_id").nullable();
            // What queued it, such as a key, and its name...
            table.string("source").length(16);
            table.string("source_name");
            table.string("status").length(16);
            table.small_integer("priority");
            // Whether `run_at` was reached, so that jobs for later cost nothing until then...
            table.boolean("due");
            table.integer("attempts").default(0);
            // Those before a person tried a dead job again...
            table.integer("forgiven").default(0);
            // Running somewhere else, so it takes none of the project's places...
            table.boolean("handed_over").default(false);
            table.timestamp("run_at");
            table.timestamp("lease_until").nullable();
            table.string("idempotency_key").length(64).nullable();
            table.text("result").nullable();
            table.text("error").nullable();
            table.string("run_id").length(36).nullable();
            table.timestamp("created_at");
            table.timestamp("finished_at").nullable();

            table.unique(["project_id", "idempotency_key"]);
            table.index(["project_id", "id"]);
        })
        .await?;
    tx.schema()
        .create("job_attempts", |table| {
            table.id();
            table.string("job_id").length(36);
            table
                .foreign("job_id")
                .references("project_jobs", "id")
                .cascade_on_delete();
            table.integer("attempt");
            table.timestamp("started_at");
            table.timestamp("finished_at").nullable();
            table.string("outcome").length(16).nullable();
            table.text("error").nullable();

            table.unique(["job_id", "attempt"]);
        })
        .await?;
    // The worker looks for these several times a second, and finished jobs aren't in them...
    for index in [
        "CREATE INDEX project_jobs_due_index ON project_jobs (project_id, name, priority DESC, run_at)
         WHERE status = 'queued' AND due",
        "CREATE INDEX project_jobs_later_index ON project_jobs (run_at) WHERE status = 'queued' AND NOT due",
        "CREATE INDEX project_jobs_running_index ON project_jobs (project_id, name) WHERE status = 'running'",
        "CREATE INDEX project_jobs_lease_index ON project_jobs (lease_until) WHERE status = 'running'",
        "CREATE INDEX project_jobs_finished_index ON project_jobs (finished_at) WHERE finished_at IS NOT NULL",
    ] {
        tx.query(index).statement().await?;
    }

    // Starting a run twice with the same key gives the same run...
    tx.schema()
        .alter("runs", |table| {
            table.string("idempotency_key").length(64).nullable();
            table.string("request_hash").length(64).nullable();

            table.unique(["project_id", "idempotency_key"]);
        })
        .await
}
