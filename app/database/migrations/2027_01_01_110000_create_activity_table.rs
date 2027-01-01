use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("activity", |table| {
            table.id();
            // No foreign keys: an entry outlives the team, the project and the person it's about...
            table.foreign_id("team_id").nullable();
            table.foreign_id("project_id").nullable();
            table.text("project").nullable();
            table.text("project_name").nullable();
            // Whose account it's about, for what isn't about a team...
            table.foreign_id("user_id").nullable();
            table.text("action");
            table.text("summary");
            // `person`, `key`, or `stacship` for us...
            table.text("actor_kind");
            table.foreign_id("actor_id").nullable();
            table.text("actor_name");
            table.text("actor_email").nullable();
            // The name of the command line's login, or the end of the key...
            table.text("actor_via").nullable();
            table.text("ip").nullable();
            table.timestamp("created_at").index();

            table.index(["team_id", "id"]);
            table.index(["project_id", "id"]);
            table.index(["user_id", "id"]);
        })
        .await?;
    // Postgres itself keeps the entries as they are, whatever the program tries. Old ones may go...
    tx.query(
        "CREATE OR REPLACE FUNCTION keep_activity() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF TG_OP = 'DELETE' THEN
                 IF OLD.created_at < now() - interval '30 days' THEN
                     RETURN OLD;
                 END IF;
             END IF;
             RAISE EXCEPTION 'entries in activity can''t be changed or removed';
         END $$;
         CREATE TRIGGER keep_activity BEFORE UPDATE OR DELETE ON activity
             FOR EACH ROW EXECUTE FUNCTION keep_activity();
         CREATE TRIGGER keep_all_activity BEFORE TRUNCATE ON activity
             FOR EACH STATEMENT EXECUTE FUNCTION keep_activity()",
    )
    .unprepared()
    .await?;

    Ok(())
}
