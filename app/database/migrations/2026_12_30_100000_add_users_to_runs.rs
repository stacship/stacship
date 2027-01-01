use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("runs", |table| {
            // Who started it, if that was a user of the app. The ID is one of `auth.users`, or of another service...
            table.string("user_id").nullable();
            table.text("user_issuer").nullable();

            table.index(["project_id", "user_id", "id"]);
        })
        .await
}
