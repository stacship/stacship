use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Entry {
    body: String,
}

/// Adds an entry, if policies allow it.
#[stacship::agent(public)]
async fn guest_book(run: &Run, entry: Entry) -> Result<u64> {
    let entries = run.db().table("entries");

    run.step("add", entries.insert(json!({ "body": entry.body }))).await
}
