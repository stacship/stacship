use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("agent_versions", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("sha256");
            table.integer("size");
            table.string("status");
            table.json("agents");
            table.text("problem").nullable();
            table.string("key_name");
            table.integer("number").nullable();
            table.timestamp("deployed_at").nullable();
            table.timestamps();
            table.unique(["project_id", "sha256"]);
            table.unique(["project_id", "number"]);
        })
        .await?;
    // Apart from the rest, so that lists of versions don't read them...
    tx.schema()
        .create("agent_files", |table| {
            table
                .foreign_id("agent_version_id")
                .primary()
                .constrained()
                .cascade_on_delete();
            table.binary("wasm");
        })
        .await?;
    tx.schema()
        .alter("projects", |table| {
            table
                .foreign_id("agent_version_id")
                .nullable()
                .constrained()
                .null_on_delete();
        })
        .await
}
