use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("teams", |table| {
            // Since when nothing of the team runs, and what its people are told...
            table.timestamp("suspended_at").nullable();
            table.text("suspended_why").nullable();
        })
        .await?;
    tx.schema()
        .alter("users", |table| {
            table.index(["created_at"]);
        })
        .await?;
    // What the watchdog stopped, so that whoever waits for the answer learns why...
    tx.schema()
        .create("database_stops", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("why");
            table.timestamp("created_at");
            table.index(["project_id", "created_at"]);
        })
        .await?;
    tx.schema()
        .alter("project_days", |table| {
            // What its database wrote to Postgres's log, in bytes. All of it goes into the backups...
            table.big_integer("written").default(0);
        })
        .await
}
