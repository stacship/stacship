use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("runs", |table| {
            // The workflow run's ID. That row has the status, input and output...
            table.string("id").length(36).primary();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.foreign_id("agent_version_id").nullable().index().constrained().null_on_delete();
            table.integer("version");
            table.string("agent").length(60);
            table.string("caller").length(16);
            table.string("key_name");
            table.timestamp("created_at");

            table.index(["project_id", "id"]);
        })
        .await?;

    // Lets a run's answers be found and removed...
    tx.query("ALTER TABLE step_answers ADD COLUMN run_id varchar(36) GENERATED ALWAYS AS (left(step_key, 36)) STORED")
        .statement()
        .await?;
    tx.query("CREATE INDEX step_answers_run_id_index ON step_answers (run_id)")
        .statement()
        .await?;

    Ok(())
}
