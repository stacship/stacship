//! An agent whose model calls a tool several times and answers in a fixed format.

use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    /// The names of the dishes.
    dishes: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Lookup {
    dish: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Bill {
    total: i64,
}

/// Adds up what dishes cost.
#[stacship::agent(public)]
async fn price_finder(run: &Run, input: Input) -> Result<Bill> {
    let price = Tool::new("price", "Look up a dish's price.", |_, lookup: Lookup| async move {
        super::effect(&lookup.dish).await
    });
    let prompt = run
        .ai("claude-haiku-5-5")
        .prompt(format!(
            "What do these dishes cost together? {}",
            input.dishes.join(", ")
        ))
        .instructions("Look up one price at a time with the tool, then add them up.")
        .tool(price);

    run.step("add up", prompt.output()).await
}
