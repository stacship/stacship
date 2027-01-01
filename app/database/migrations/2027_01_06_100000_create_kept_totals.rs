use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // What a project's runs, jobs and agents take in this database, in bytes...
    tx.schema()
        .create("kept_totals", |table| {
            table
                .foreign_id("project_id")
                .primary()
                .constrained()
                .cascade_on_delete();
            // Counted up with everything that's saved, and measured again now and then...
            table.big_integer("bytes").default(0);
            table.timestamp("measured_at").nullable();
        })
        .await
}
