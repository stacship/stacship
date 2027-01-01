use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // Totals, so there is one row for each project and day, however much happens...
    tx.schema()
        .create("project_days", |table| {
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.date("day");
            table.big_integer("requests").default(0);
            // Those that were refused, because there were too many in a second...
            table.big_integer("refused_requests").default(0);
            table.big_integer("emails").default(0);
            // What agents computed, in milliseconds...
            table.big_integer("computing").default(0);
            // The last sizes of the day, in bytes...
            table.big_integer("database_size").nullable();
            table.big_integer("files_size").nullable();
            table.primary(["project_id", "day"]);
        })
        .await?;
    // What the team was told about: 80 or 100 percent...
    tx.schema()
        .create("limit_warnings", |table| {
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("name").length(20);
            table.integer("percent");
            table.primary(["project_id", "name"]);
        })
        .await?;
    // Tables of full databases that have space to give back...
    tx.schema()
        .create("table_cleanups", |table| {
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.text("name");
            // Rows that are gone, or were refused...
            table.big_integer("rows");
            table.timestamp("clean_at").index();
            table.primary(["project_id", "name"]);
        })
        .await?;
    tx.schema()
        .alter("storage_totals", |table| {
            table.drop_column("warned_at");
        })
        .await?;
    tx.schema()
        .alter("activity", |table| {
            // As long as the team's plan said then. Null is a year...
            table.timestamp("kept_until").nullable();
        })
        .await
}
