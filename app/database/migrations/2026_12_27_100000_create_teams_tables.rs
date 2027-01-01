use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("teams", |table| {
            table.id();
            table.string("name");
            table.string("slug").unique();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("memberships", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("role");
            table.timestamps();

            table.unique(["team_id", "user_id"]);
            table.index(["user_id"]);
        })
        .await?;
    tx.schema()
        .create("invitations", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.string("email");
            table.string("role");
            table.timestamp("expires_at");
            table.timestamps();

            table.unique(["team_id", "email"]);
        })
        .await?;
    tx.schema()
        .create("projects", |table| {
            table.id();
            // No cascade: a project will own a database, which deleting its row would leave behind...
            table.foreign_id("team_id").constrained();
            table.string("name");
            table.string("reference").unique();
            table.timestamps();

            table.index(["team_id"]);
        })
        .await
}
