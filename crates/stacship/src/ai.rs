use std::future::Future;
use std::pin::Pin;

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use schemars::transform::{RecursiveTransform, Transform};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stacship_protocol::{Call, ToolSpec};

use crate::{Error, Result, Run, rt};

/// A model.
#[derive(Clone, Debug)]
pub struct Ai {
    pub(crate) model: String,
}

impl Ai {
    pub fn prompt(self, prompt: impl Into<String>) -> Prompt {
        Prompt {
            prompt: stacship_protocol::Prompt {
                model: self.model,
                prompt: prompt.into(),
                ..Default::default()
            },
            tools: Vec::new(),
        }
    }
}

/// What a model answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    /// The exact model that answered.
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// A question to a model. Awaiting it returns a [`Reply`], and [`output`](Self::output) your own type.
#[must_use = "it does nothing until it's given to `run.step`"]
pub struct Prompt {
    prompt: stacship_protocol::Prompt,
    tools: Vec<Tool>,
}

impl Prompt {
    /// How the model should behave, apart from the question itself.
    pub fn instructions(mut self, instructions: impl Into<String>) -> Self {
        self.prompt.instructions = instructions.into();
        self
    }

    /// Let the model call `tool` while it works on its answer.
    pub fn tool(mut self, tool: Tool) -> Self {
        self.prompt.tools.push(tool.spec.clone());
        self.tools.push(tool);
        self
    }

    /// Make the model answer with a `T`, which must be a struct. The doc comments of its fields tell the model what
    /// belongs in them.
    pub async fn output<T: DeserializeOwned + JsonSchema>(mut self) -> Result<T> {
        self.prompt.schema = Some(schema::<T>("a model's answer")?);
        let reply = self.await?;

        serde_json::from_str(&reply.text)
            .map_err(|error| Error::new(format!("the model's answer isn't what this agent expects: {error}")))
    }
}

impl IntoFuture for Prompt {
    type Output = Result<Reply>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            for tool in &self.tools {
                if let Some(problem) = &tool.problem {
                    return Err(problem.clone());
                }
            }
            let reply = rt::call_with_tools(Call::Prompt(self.prompt), self.tools).await?;

            Ok(serde_json::from_value(reply)?)
        })
    }
}

type Handler = Box<dyn Fn(Value) -> Pin<Box<dyn Future<Output = Result<Value>>>>>;

/// Something a model can ask the agent to do.
///
/// ```no_run
/// # use stacship::prelude::*;
/// #[derive(Deserialize, JsonSchema)]
/// struct Lookup {
///     /// The dish's name, exactly as on the menu.
///     dish: String,
/// }
///
/// let price = Tool::new("price", "Look up a dish's price.", |run, lookup: Lookup| async move {
///     run.db().table("dishes").select(["price"]).eq("name", lookup.dish).first::<Value>().await
/// });
/// ```
pub struct Tool {
    pub(crate) spec: ToolSpec,
    pub(crate) handler: Handler,
    problem: Option<Error>,
}

impl Tool {
    /// `work` gets the run and the model's arguments, whose type must be a struct. The model sees what it returns, also
    /// when that's an error.
    ///
    /// It already runs inside the prompt's step, so it can use `run.db()` directly.
    pub fn new<Args, Output, F>(
        name: impl Into<String>,
        description: impl Into<String>,
        work: impl Fn(Run, Args) -> F + 'static,
    ) -> Self
    where
        Args: DeserializeOwned + JsonSchema,
        Output: Serialize,
        F: Future<Output = Result<Output>> + 'static,
    {
        let name = name.into();
        let (schema, problem) = match schema::<Args>(&format!("the arguments of the tool `{name}`")) {
            Ok(schema) => (schema, None),
            Err(problem) => (Value::Null, Some(problem)),
        };

        Self {
            spec: ToolSpec {
                name,
                description: description.into(),
                schema,
            },
            handler: Box::new(move |args| {
                let work = serde_json::from_value(args).map(|args| work(Run(()), args));
                Box::pin(async move { Ok(serde_json::to_value(work?.await?)?) })
            }),
            problem,
        }
    }
}

/// The JSON Schema of `T`, in the form that all model providers take.
fn schema<T: JsonSchema>(what: &str) -> Result<Value> {
    // Providers check nested types only where they're used, know no `oneOf`, and have no formats for numbers...
    let mut settings = SchemaSettings::draft2020_12();
    settings.inline_subschemas = true;
    settings.meta_schema = None;
    let mut schema = settings.into_generator().into_root_schema_for::<T>();
    RecursiveTransform(|schema: &mut schemars::Schema| {
        if let Some(variants) = schema.remove("oneOf") {
            schema.insert("anyOf".into(), variants);
        }
        if schema.get("type") != Some(&"string".into()) {
            schema.remove("format");
        }
    })
    .transform(&mut schema);

    if schema.get("type") != Some(&"object".into()) {
        return Err(Error::new(format!(
            "{what} must be a struct. Put `{}` in a field of one",
            T::schema_name()
        )));
    }

    Ok(schema.to_value())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct Edit {
        /// Short.
        title: String,
        dishes: Vec<Dish>,
    }

    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct Dish {
        price: u32,
        kind: Kind,
    }

    #[derive(JsonSchema)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Kind {
        /// Before the meal.
        Starter,
        /// The meal itself.
        Main,
    }

    #[test]
    fn a_schema_has_only_what_providers_know() {
        let schema = schema::<Edit>("it").unwrap();
        assert_eq!(schema["properties"]["title"]["description"], "Short.");
        let dish = &schema["properties"]["dishes"]["items"]["properties"];
        assert_eq!(dish["price"]["type"], "integer");
        assert_eq!(dish["kind"]["anyOf"][0]["const"], "starter");
        let text = schema.to_string();
        for unknown in ["$ref", "$schema", "oneOf", "format"] {
            assert!(!text.contains(unknown), "{unknown}: {text}");
        }
    }

    #[test]
    fn a_list_must_be_in_a_struct() {
        let error = schema::<Vec<Dish>>("a model's answer").unwrap_err().to_string();
        assert!(error.contains("must be a struct"), "{error}");
    }

    #[test]
    fn a_tool_takes_its_schema_from_the_arguments() {
        let tool = Tool::new("price", "Look it up.", |_, dish: Edit| async move { Ok(dish.title) });
        assert_eq!(tool.spec.schema["required"], json!(["title", "dishes"]));
    }

    impl<'de> Deserialize<'de> for Edit {
        fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
            unreachable!()
        }
    }
}
