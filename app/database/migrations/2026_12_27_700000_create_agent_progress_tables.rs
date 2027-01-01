use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("step_answers", |table| {
            table.text("step_key");
            table.string("name");
            table.text("answer");
            table.timestamp("created_at").use_current();

            table.primary(["step_key", "name"]);
        })
        .await?;

    tx.schema()
        .create("run_events", |table| {
            table.id();
            table.string("run_id").length(36);
            table.string("kind").length(32);
            table.text("data");
            table.timestamp("created_at").use_current();

            table.index(["run_id", "id"]);
        })
        .await
}
