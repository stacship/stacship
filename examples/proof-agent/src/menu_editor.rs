//! The example in the documentation of the `stacship` crate.

use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    menu_id: i64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Edit {
    title: String,
    /// Two sentences at most.
    description: String,
}

/// Improves the texts of a menu.
#[stacship::agent]
async fn menu_editor(run: &Run, input: Input) -> Result<Edit> {
    let menu = run.db().table("menus").eq("id", input.menu_id);
    let current: Value = run.step("load", menu.clone().one()).await?;
    run.log(format!("Improving menu {}.", input.menu_id));
    let edit: Edit = run
        .step(
            "edit",
            run.ai("claude-sonnet-5-6")
                .prompt(format!("Improve this menu: {current}"))
                .output(),
        )
        .await?;
    run.approval("publish", &edit).await?;
    run.step("save", menu.update(&edit)).await?;

    Ok(edit)
}
