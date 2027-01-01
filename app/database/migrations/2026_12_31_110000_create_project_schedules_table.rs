use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // `[schedules]` as they were deployed last, and what happened with them...
    tx.schema()
        .create("project_schedules", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("name").length(60);
            table.string("cron").length(100);
            table.string("timezone").length(64);
            // One of `[jobs]`, or an agent...
            table.string("starts").length(60);
            table.text("input");
            // Null while it's paused...
            table.timestamp("next_at").nullable();
            table.timestamp("last_at").nullable();
            table.string("last_job_id").length(36).nullable();
            // Why it started nothing the last time...
            table.text("last_error").nullable();
            table.timestamp("paused_at").nullable();
            table.string("paused_by").nullable();

            table.unique(["project_id", "name"]);
            table.index(["next_at"]);
        })
        .await
}
