use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("users", |table| {
            // The secret of their authenticator and the recovery codes, encrypted...
            table.text("two_factor").nullable();
        })
        .await?;
    // Nobody asked the accounts from before to confirm their address...
    tx.query("UPDATE users SET email_verified_at = created_at WHERE email_verified_at IS NULL")
        .update()
        .await?;

    Ok(())
}
