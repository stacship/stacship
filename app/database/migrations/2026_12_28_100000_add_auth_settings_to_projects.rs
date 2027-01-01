use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.json("auth_settings").nullable();
            table.text("email_problem").nullable();
        })
        .await
}
