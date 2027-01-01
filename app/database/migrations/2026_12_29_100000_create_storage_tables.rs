use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.json("buckets").nullable();
        })
        .await?;
    // What is in the storage, or will be when an upload is done. The project can't change these...
    tx.schema()
        .create("stored_files", |table| {
            table.uuid("id").primary();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("bucket").length(63);
            table.text("path");
            table.big_integer("size");
            table.string("type").length(100);
            // Who may report an upload...
            table.text("uploader");
            table.boolean("replaces");
            // When to look whether the project still uses it. Null while it does...
            table.timestamp("check_after").nullable();
            table.timestamp("created_at");
            table.index(["project_id", "id"]);
            table.index(["check_after"]);
        })
        .await?;
    tx.schema()
        .create("storage_totals", |table| {
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.big_integer("bytes");
            table.timestamp("warned_at").nullable();
            table.primary(["project_id"]);
        })
        .await
}
