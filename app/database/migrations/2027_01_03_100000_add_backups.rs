use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            // Since when it waits to be removed for good...
            table.timestamp("deleted_at").nullable();
            // When its database was looked at last for the daily copy, and how much had ever been changed in it then...
            table.timestamp("backup_checked_at").nullable();
            table.string("backup_mark").nullable();
        })
        .await?;
    // Copies of projects' databases. The content is in the storage, encrypted...
    tx.schema()
        .create("project_backups", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("why");
            // Its name in the storage...
            table.uuid("object").unique();
            table.text("key");
            // In the storage, and of the database itself...
            table.big_integer("size");
            table.big_integer("database_size");
            table.integer("schema_version");
            // What we keep about the database, as it was then...
            table.json("details");
            table.timestamp("tested_at").nullable();
            table.timestamp("taken_at");
            table.index(["project_id", "taken_at"]);
        })
        .await?;
    tx.schema()
        .create("project_restores", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.foreign_id("backup_id").nullable().references("project_backups").null_on_delete();
            table.timestamp("backup_taken_at");
            // The copy of what was there before, to undo it...
            table
                .foreign_id("before_id")
                .nullable()
                .references("project_backups")
                .null_on_delete();
            table.string("requested_by");
            table.string("status");
            table.integer("missing_files").nullable();
            table.text("problem").nullable();
            table.timestamp("created_at");
            table.timestamp("finished_at").nullable();
            table.index(["project_id", "created_at"]);
        })
        .await?;
    // One at a time...
    tx.query("CREATE UNIQUE INDEX project_restores_running ON project_restores (project_id) WHERE finished_at IS NULL")
        .unprepared()
        .await?;

    Ok(())
}
