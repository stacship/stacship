use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("cli_logins", |table| {
            table.id();
            table.string("name");
            table.string("code").length(9).unique();
            table.string("hash").length(64).unique();
            table.foreign_id("user_id").nullable().constrained().cascade_on_delete();
            table.timestamp("expires_at").index();
            table.timestamp("created_at");
        })
        .await
}
