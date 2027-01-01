use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("users", |table| {
            // Whether they want emails about failed jobs and runs...
            table.boolean("failure_emails").default(true);
        })
        .await?;
    // What a team was told about, so that it isn't told again in the same hour...
    tx.schema()
        .create("failure_notices", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            // `job` or `agent`, and its name...
            table.string("kind");
            table.string("name");
            table.timestamp("told_at");
            // How many more failed since then...
            table.integer("missed");
            table.unique(["project_id", "kind", "name"]);
        })
        .await?;

    Ok(())
}
