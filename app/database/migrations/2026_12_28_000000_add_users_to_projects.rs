use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            // Which of `provisioning.rs`'s schemas the database has. Those from before this column have the first...
            table.integer("schema_version").default(1);
        })
        .await?;
    tx.schema()
        .create("signing_keys", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            // Names the key in tokens...
            table.string("name").length(40).unique();
            // Encrypted with APP_KEY...
            table.text("private_key");
            table.text("public_key");
            table.timestamp("signs_from");
            table.timestamps();
            table.index(["project_id", "signs_from"]);
        })
        .await
}
