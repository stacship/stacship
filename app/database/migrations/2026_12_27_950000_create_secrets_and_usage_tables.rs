use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("secrets", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.string("name").length(60);
            // Encrypted with APP_KEY...
            table.text("value");
            table.string("host").nullable();
            table.timestamps();
            table.unique(["project_id", "name"]);
        })
        .await?;
    // Totals, so they can stay when the details of runs are removed...
    tx.schema()
        .create("usage_days", |table| {
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.date("day");
            table.string("model").length(100);
            table.big_integer("turns");
            table.big_integer("input_tokens");
            table.big_integer("output_tokens");
            // In billionths of a dollar...
            table.big_integer("cost");
            // Turns that aren't in `cost`, because nobody knows their price...
            table.big_integer("unpriced_turns");
            table.primary(["project_id", "day", "model"]);
        })
        .await?;
    tx.schema()
        .alter("projects", |table| {
            // For models, in cents. Without one, there is no limit...
            table.big_integer("monthly_limit").nullable();
        })
        .await
}
