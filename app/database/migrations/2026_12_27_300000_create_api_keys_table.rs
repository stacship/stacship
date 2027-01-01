use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("api_keys", |table| {
            table.id();
            table.foreign_id("project_id").index().constrained().cascade_on_delete();
            table.string("name");
            table.string("kind");
            table.string("hash").length(64).unique();
            table.string("ending").length(4);
            table.json("scopes");
            table.timestamp("last_used_at").nullable();
            table.timestamp("expires_at").nullable();
            table.timestamp("created_at");
        })
        .await
}
