use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("deploys", |table| {
            table.id();
            table.foreign_id("project_id").index().constrained().cascade_on_delete();
            table.string("key_name");
            table.json("files");
            table.json("plan");
            table.string("status");
            table.string("decided_by").nullable();
            table.timestamps();
        })
        .await
}
