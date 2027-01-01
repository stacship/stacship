//! The agents that StacShip's own tests run.

mod guest_book;
mod librarian;
mod menu_editor;
mod messenger;
mod shop;
mod starter;

use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    mode: String,
}

/// Shows one behavior.
///
/// `mode` picks which one.
#[stacship::agent]
async fn proof(run: &Run, input: Input) -> Result<Value> {
    match input.mode.as_str() {
        "steps" => steps(run).await,
        "approval" => approval(run).await,
        "tools" => tools(run).await,
        "outside_step" => run.db().table("notes").eq("id", 1).one().await,
        "mistake" => run.step("check", async { Err(Error::new("the menu is empty")) }).await,
        "busy" => {
            run.step("check", async { Err(Error::temporary("the kitchen is busy")) })
                .await
        }
        "database" => database(run).await,
        "write" => write(run).await,
        "logs" => logs(run).await,
        "many_logs" => {
            for number in 0..1_100 {
                run.log(number);
            }

            Ok(json!("done"))
        }
        "many_steps" => {
            for number in 0..2_000 {
                run.step(format!("step {number}"), async { Ok(()) }).await?;
            }

            Ok(json!("done"))
        }
        "large_output" => run.step("fill", async { Ok(json!("x".repeat(1_500_000))) }).await,
        "large_message" => run.step("fill", async { Ok(json!("x".repeat(5_000_000))) }).await,
        "large_answer" => Ok(json!("x".repeat(1_500_000))),
        "long_sleep" => {
            run.sleep(Duration::from_secs(u64::MAX / 2)).await?;

            Ok(json!("done"))
        }
        "bad_name" => run.step("one\0two", async { Ok(json!("done")) }).await,
        "reserved_name" => run.step("stacship:turn 1", async { Ok(json!("done")) }).await,
        "null_error" => Err(Error::new("a\0b")),
        // Never waits long, so only the step's time limit can end it...
        "pestering" => {
            run.step("ask", async {
                loop {
                    let _ = stacship::rt::function::<Value>("no.such", json!({})).await;
                }
            })
            .await
        }
        "pestering_outside" => loop {
            let _ = stacship::rt::function::<Value>("no.such", json!({})).await;
        },
        "loop" => loop {
            std::hint::black_box(());
        },
        "memory" => {
            let mut hoard = Vec::new();
            loop {
                hoard.push(vec![1_u8; 1 << 20]);
            }
        }
        "panic" => panic!("the menu has no items"),
        mode => Err(Error::new(format!("unknown mode `{mode}`"))),
    }
}

/// Three steps with a visible effect each. The second is slow, so a test can stop the worker in it.
async fn steps(run: &Run) -> Result<Value> {
    let mut outputs = Vec::new();
    for name in ["one", "two", "three"] {
        outputs.push(run.step(name, effect(name)).await?);
    }

    Ok(json!(outputs))
}

async fn approval(run: &Run) -> Result<Value> {
    run.sleep(Duration::from_secs(3600)).await?;
    run.approval("publish", json!({ "title": "New menu" })).await?;

    run.step("publish", effect("publish")).await
}

/// Logs everywhere it can: before and after a pause, in a step, and right before the end.
async fn logs(run: &Run) -> Result<Value> {
    run.log("before the pause");
    run.sleep(Duration::from_secs(3600)).await?;
    run.log("after the pause");
    run.step("work", async {
        run.log("in the step");
        Ok(json!(1))
    })
    .await?;
    run.log(format!("the end\0 {}", "x".repeat(6_000)));

    Ok(json!("done"))
}

async fn tools(run: &Run) -> Result<Value> {
    #[derive(Deserialize, JsonSchema)]
    struct Lookup {
        dish: String,
    }

    // Calls the platform from inside the tool...
    let price = Tool::new("price", "Look up a dish's price.", |_, lookup: Lookup| async move {
        effect(&lookup.dish).await
    });
    let prompt = run
        .ai("claude-haiku-5-5")
        .prompt("What does the soup cost?")
        .instructions("You know the menu.")
        .tool(price);
    let reply = run.step("ask", prompt).await?;

    Ok(json!(reply.text))
}

/// Uses everything that `run.db()` can do, on the notes of user `a`.
async fn database(run: &Run) -> Result<Value> {
    let notes = run.db().table("notes");
    let first: Value = run
        .step("load", notes.clone().select(["body"]).eq("id", 1).one())
        .await?;
    let note = |body: &str| json!({ "user_id": "a", "body": body });
    let added = run
        .step("add", notes.clone().insert([note("new 1"), note("new 2")]))
        .await?;
    let changed: Vec<Value> = run
        .step(
            "change",
            notes
                .clone()
                .select(["body", "stars"])
                .eq("body", "new 1")
                .update(json!({ "stars": 4 }))
                .returning(),
        )
        .await?;
    let new = notes.select(["body"]).like("body", "new*").is_not_null("stars");
    let listed: Vec<Value> = run.step("list", new.clone().order_desc("stars").all()).await?;
    let count = run.step("count", new.clone().count()).await?;
    let deleted = run.step("delete", new.clone().delete()).await?;
    let none: Option<Value> = run.step("look again", new.first()).await?;

    Ok(json!([first, added, changed, listed, count, deleted, none]))
}

/// Adds a note and then takes a while, so a test can stop the worker before or after the note is saved.
async fn write(run: &Run) -> Result<Value> {
    let notes = run.db().table("notes");

    run.step("save", async {
        let added = notes.insert(json!({ "body": "once" })).await?;
        effect("two").await?;

        Ok(json!(added))
    })
    .await
}

/// A function that only the tests' platform has. It says how many things were done so far.
async fn effect(name: &str) -> Result<Value> {
    stacship::rt::function("proof.effect", json!({ "name": name })).await
}
