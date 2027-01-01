use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            // `[live]` as it was deployed last...
            table.json("live_settings").nullable();
        })
        .await?;
    // What changed in tables that apps can watch. Every server reads it for the people connected to it, so a line only
    // stays for a minute. Lines of a project that was deleted go with the others, so this needs no foreign key...
    tx.schema()
        .create("live_changes", |table| {
            table.id();
            table.foreign_id("project_id");
            // Without one, everything may have changed...
            table.text("table_name").nullable();
            // The keys of the rows, or null when it's better to read the table again...
            table.text("keys").nullable();
            table.timestamp("created_at").index();
        })
        .await
}
