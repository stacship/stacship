use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("secrets", |table| {
            // Only checks what webhooks receive...
            table.boolean("webhook").default(false);
        })
        .await?;
    // `[webhooks]` as they were deployed last. What they receive is in `project_jobs`...
    tx.schema()
        .create("project_webhooks", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("name").length(60);
            table.text("settings");
            table.timestamp("last_at").nullable();
            table.string("last_job_id").length(36).nullable();
            // The last request that wasn't accepted, and why...
            table.timestamp("refused_at").nullable();
            table.text("refused_why").nullable();

            table.unique(["project_id", "name"]);
        })
        .await
}
