//! The JSON messages between an agent and the runtime. Both sides compile this crate.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What an agent reports each time it is polled.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Poll {
    /// It is waiting for answers. `requests` holds the ones it has not sent before.
    Pending {
        requests: Vec<Request>,
    },
    Done {
        output: Value,
    },
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub call: Call,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Call {
    /// Start a step. Answered with a [`Begin`].
    BeginStep {
        name: String,
    },
    /// The work of the step that was told to run has finished.
    EndStep {
        result: Result<Value, Failure>,
    },
    Sleep {
        seconds: u64,
    },
    Approval {
        name: String,
        details: Value,
    },
    /// Write a line for whoever watches the run. It isn't answered.
    Log {
        message: String,
    },
    /// Call one of the platform's functions, such as `db.select`. Only allowed inside a step.
    Function {
        name: String,
        args: Value,
    },
    /// Prompt a model, which may call the listed tools. Only allowed inside a step.
    Prompt(Prompt),
    /// The tool call `call` has finished.
    ToolResult {
        call: u64,
        result: Result<Value, Failure>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Begin {
    /// Do the work now.
    Run,
    /// The step finished in an earlier attempt, with this output.
    Recorded { output: Value },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    /// The provider's name for it.
    pub model: String,
    pub instructions: String,
    pub prompt: String,
    pub tools: Vec<ToolSpec>,
    /// The JSON Schema of the answer. Without it, the answer is text.
    #[serde(default)]
    pub schema: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// The arguments of the function `http.send`. It's answered with an [`HttpResponse`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub query: Vec<(String, HttpValue)>,
    #[serde(default)]
    pub headers: Vec<(String, HttpValue)>,
    /// A name and a password.
    #[serde(default)]
    pub basic_auth: Option<(HttpValue, HttpValue)>,
    #[serde(default)]
    pub body: Option<HttpBody>,
}

/// Secrets are apart from texts, so nothing that a user or a model writes can turn into one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpValue {
    Text(String),
    /// The platform puts the secret here when it sends the request.
    Secret {
        name: String,
        prefix: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpBody {
    Json(Value),
    Form(Vec<(String, HttpValue)>),
    Text { content_type: String, text: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    /// With names in lowercase.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// What an agent says about itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub name: String,
    pub description: String,
    /// Whether anyone with a public key may start it.
    pub public: bool,
    /// Whether every signed-in user of the app may start it. Older files don't say it.
    #[serde(default)]
    pub signed_in: bool,
    /// Whether it uses the database without row-level security, whoever starts it.
    pub skips_policies: bool,
    /// The JSON Schema of its input.
    pub input: Value,
}

/// Why something failed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub message: String,
    /// Whether it may work later.
    pub retry: bool,
}

/// The runtime's answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub id: u64,
    pub result: Result<Value, Failure>,
}

/// The model wants to run a tool that prompt `prompt` listed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: u64,
    pub prompt: u64,
    pub name: String,
    pub args: Value,
}
