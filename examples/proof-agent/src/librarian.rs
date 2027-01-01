//! An agent for signed-in users that uses all of `run.storage()`.

use stacship::prelude::*;

#[derive(Deserialize, JsonSchema)]
struct Input {
    /// What to do: `tour`, `read`, `measure`, `write`, `slow_write`, `list`, `delete`, `who` or `wait`.
    task: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    text: String,
}

/// Keeps a user's notes as files.
#[stacship::agent(signed_in)]
async fn librarian(run: &Run, input: Input) -> Result<Value> {
    let notes = run.storage().bucket("notes");
    let user = run.user_id().await?;
    let file = notes.file(&input.path);

    match input.task.as_str() {
        "tour" => {
            let folder = user.unwrap_or_else(|| "nobody".into());
            let path = format!("{folder}/tour.json");
            let file = notes.file(&path);
            let saved = run
                .step("save", file.clone().write("application/json", r#"{"stars":4}"#))
                .await?;
            let first: Value = run.step("load", file.clone().json()).await?;
            run.step("replace", file.clone().write("text/plain", "four stars").replace())
                .await?;
            let second = run.step("load again", file.clone().text()).await?;
            let bytes = run.step("load bytes", file.clone().bytes()).await?;
            let found = run.step("find", file.clone().find()).await?;
            let listed = run.step("list", notes.list(format!("{folder}/")).limit(1)).await?;
            let deleted = run.step("delete", file.clone().delete()).await?;
            let gone = run.step("find again", file.find()).await?;

            Ok(json!({
                "owner": saved.owner,
                "first": first,
                "second": second,
                "bytes": bytes.len(),
                "type": found.map(|file| file.file_type),
                "listed": listed.files.len(),
                "deleted": deleted,
                "gone": gone.is_none(),
            }))
        }
        "read" => Ok(json!(run.step("read", file.text()).await?)),
        // Reads the whole file several times, but returns only its size...
        "measure" => {
            run.step("measure", async {
                let mut bytes = 0;
                for _ in 0..input.text.parse()? {
                    bytes = file.clone().bytes().await?.len();
                }

                Ok(json!(bytes))
            })
            .await
        }
        "write" => Ok(json!(
            run.step("write", file.write("text/plain", input.text)).await?.path
        )),
        // Slow after the write, so a test can stop the worker there...
        "slow_write" => {
            run.step("write", async {
                let saved = file.write("text/plain", input.text).await?;
                super::effect("two").await?;

                Ok(json!(saved.path))
            })
            .await
        }
        "list" => {
            let found = run.step("list", notes.list(&input.path)).await?;

            Ok(json!(found.files.iter().map(|file| &file.path).collect::<Vec<_>>()))
        }
        "delete" => Ok(json!(run.step("delete", file.delete()).await?)),
        "who" => Ok(json!(user)),
        "wait" => {
            run.sleep(Duration::from_secs(3600)).await?;
            let entry = json!({ "body": input.text });

            Ok(json!(run.step("add", run.db().table("notes").insert(entry)).await?))
        }
        task => Err(Error::new(format!("unknown task `{task}`"))),
    }
}
