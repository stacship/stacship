//! Starting agents and following their runs.

use laravel::container::Inject;
use laravel::http::Created;
use laravel::prelude::*;
use laravel::url;
use laravel::workflow::Status;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::http::guards;
use crate::http::handlers::api::{idempotency_key, read_optional_body};
use crate::http::handlers::runs as dashboard;
use crate::models::{ApiKey, KeyKind, Project, Team};
use crate::services::project_connections::ProjectConnections;
use crate::services::project_database::Caller;
use crate::services::run_events::{self, KINDS};
use crate::services::runs::{self, Details, Filter, PAGE, Run, Starter};
use crate::workflows::Decision;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    #[serde(default)]
    input: Option<Value>,
    #[serde(default, rename = "as")]
    run_as: Option<As>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum As {
    Public,
    Service,
}

/// Who asks about runs. A user sees only their own, also when a server sends the user's token with a secret key.
struct Asker {
    key: Authenticated<ApiKey>,
    caller: Caller,
}

impl Asker {
    async fn of(
        key: Authenticated<ApiKey>,
        connections: &ProjectConnections,
        request: &Request,
    ) -> laravel::Result<Self> {
        let caller = guards::caller(&key, request);
        if guards::has_user(request) {
            // The token alone doesn't say whether they signed out or were blocked...
            let project = Project::find_or_fail(key.project_id).await?;
            connections.open(&project)?.check(&caller).await?;
        }

        Ok(Self { key, caller })
    }

    /// Whether they may see everything about the project's runs.
    fn is_server(&self) -> bool {
        self.caller == Caller::Service
    }

    /// The project's run, unless they may not see it.
    async fn find(&self, id: &str) -> laravel::Result<Details> {
        runs::details(runs::find_for(self.key.project_id, &self.caller, id).await?).await
    }

    /// An app gets the result. How the agent works is for its developers.
    async fn view(&self, details: &Details) -> laravel::Result<Value> {
        let mut view;
        if self.is_server() {
            let project = Project::find_or_fail(self.key.project_id).await?;
            let team = Team::find_or_fail(project.team_id).await?;
            view = serde_json::to_value(details)?;
            view["url"] = url::route(dashboard::show, (&team, &project, &details.run.id))?.into();
        } else {
            view = details.run.summary();
            view["output"] = details.output.clone();
        }

        Ok(view)
    }
}

pub async fn store(
    key: Authenticated<ApiKey>,
    Params(agent): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Response> {
    let start: Start = read_optional_body(&request, r#"{"input": {"menu_id": 1}}"#)?;
    let asker = Asker::of(key, &connections, &request).await?;
    let caller = match (&asker.caller, start.run_as) {
        (caller, None) => caller.clone(),
        (Caller::Service | Caller::Anonymous, Some(As::Public)) => Caller::Anonymous,
        (Caller::Service, Some(As::Service)) => Caller::Service,
        (Caller::Anonymous, Some(As::Service)) => {
            return Err(ApiError::build(
                ErrorCode::PermissionDenied,
                "A public key can't start a run with the permissions of a secret key.",
                "Leave out `as`, or start the run on a server with a secret key.",
            ));
        }
        (_, Some(_)) => {
            return Err(ApiError::build(
                ErrorCode::PermissionDenied,
                "A run that a signed-in user starts has this user's permissions.",
                "Leave out `as`, or send only the key without the user's token.",
            ));
        }
    };
    let input = start.input.unwrap_or_else(|| json!({}));
    let once = idempotency_key(&request)?;
    let (id, is_new) = runs::start(&asker.key, &caller, &agent, input, once).await?;
    let view = asker
        .view(&runs::find(asker.key.project_id, &id.to_string()).await?)
        .await?;

    Ok(if is_new {
        Created(view).into_response()
    } else {
        Json(view).into_response()
    })
}

pub async fn show(
    key: Authenticated<ApiKey>,
    Params(run): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let asker = Asker::of(key, &connections, &request).await?;

    Ok(Json(asker.view(&asker.find(&run).await?).await?))
}

fn only_secret(key: &ApiKey, action: &str) -> laravel::Result<()> {
    if key.kind == KeyKind::Secret {
        return Ok(());
    }

    Err(ApiError::build(
        ErrorCode::PermissionDenied,
        format!("A public key can't {action}."),
        "Do this on a server with a secret key.",
    ))
}

/// The newest runs first. A user gets only their own.
pub async fn index(
    key: Authenticated<ApiKey>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let asker = Asker::of(key, &connections, &request).await?;
    if asker.caller == Caller::Anonymous {
        // Everyone has the same public key, so this would show them each other's runs...
        return Err(ApiError::build(
            ErrorCode::PermissionDenied,
            "A public key can't list runs.",
            "Send a user's token as well to list their own, or do this on a server with a secret key.",
        ));
    }
    let filter = Filter {
        starter: Starter::of(&asker.caller),
        ..filter(request.uri().query().unwrap_or_default())?
    };
    let (runs, has_more) = runs::list(asker.key.project_id, &filter).await?;
    if asker.is_server() {
        return Ok(Json(json!({ "runs": runs, "has_more": has_more })));
    }
    let runs: Vec<_> = runs.iter().map(Run::summary).collect();

    Ok(Json(json!({ "runs": runs, "has_more": has_more })))
}

fn filter(query: &str) -> laravel::Result<Filter> {
    let mut filter = Filter {
        limit: PAGE,
        ..Filter::default()
    };
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let fix = match name.as_ref() {
            "agent" => {
                filter.agent = Some(value.into());
                continue;
            }
            "status" => {
                filter.status = Status::from_name(&value);
                if filter.status.is_some() {
                    continue;
                }
                "Use `pending`, `running`, `waiting`, `completed`, `failed` or `cancelled`."
            }
            "before" => {
                filter.before = value.parse().ok();
                if filter.before.is_some() {
                    continue;
                }
                "Use the ID of the last run you got."
            }
            "limit" => {
                filter.limit = value.parse().unwrap_or_default();
                if (1..=100).contains(&filter.limit) {
                    continue;
                }
                "Use a number from 1 to 100."
            }
            _ => "Use `agent`, `status`, `before` and `limit`.",
        };

        return Err(ApiError::build(
            ErrorCode::InvalidQuery,
            format!("`{name}={value}` isn't a filter for runs."),
            fix,
        ));
    }

    Ok(filter)
}

/// What happened in a run: as a list, or live for who accepts `text/event-stream`.
pub async fn events(
    key: Authenticated<ApiKey>,
    Params(run): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    only_secret(&key, "see what an agent does")?;
    let live = request
        .header("accept")
        .is_some_and(|accept| accept.contains("text/event-stream"));
    let wanted = Wanted::read(request.uri().query().unwrap_or_default(), live)?;
    let run = runs::find(key.project_id, &run).await?.run;
    if live {
        // Sent by a client that lost its connection...
        let after = last_event(&request).unwrap_or(wanted.after);

        return Ok(run_events::watch(run.id.parse()?, after).into_response());
    }
    let (events, has_more) = run_events::list(&run.id, wanted.after, wanted.kind.as_deref(), wanted.limit).await?;

    Ok(Json(json!({ "events": events, "has_more": has_more })).into_response())
}

/// The last event that a browser got before it connected again.
pub fn last_event(request: &Request) -> Option<i64> {
    request.header("last-event-id")?.parse().ok()
}

struct Wanted {
    after: i64,
    kind: Option<String>,
    limit: i64,
}

impl Wanted {
    fn read(query: &str, live: bool) -> laravel::Result<Self> {
        let mut wanted = Self {
            after: 0,
            kind: None,
            limit: 100,
        };
        for (name, value) in form_urlencoded::parse(query.as_bytes()) {
            let fix = match name.as_ref() {
                "after" => match value.parse() {
                    Ok(after) => {
                        wanted.after = after;
                        continue;
                    }
                    Err(_) => "Use the ID of the last event you got.",
                },
                _ if live => "Only `after` can be used while watching.",
                "kind" => {
                    if KINDS.contains(&value.as_ref()) {
                        wanted.kind = Some(value.into());
                        continue;
                    }
                    "Use one of the kinds in `/api/v1/openapi.json`, such as `log`."
                }
                "limit" => match value.parse() {
                    Ok(limit @ 1..=1000) => {
                        wanted.limit = limit;
                        continue;
                    }
                    _ => "Use a number from 1 to 1000.",
                },
                _ => "Use `after`, `kind` and `limit`.",
            };

            return Err(ApiError::build(
                ErrorCode::InvalidQuery,
                format!("`{name}={value}` can't be used for events."),
                fix,
            ));
        }

        Ok(wanted)
    }
}

pub async fn cancel(
    key: Authenticated<ApiKey>,
    Params(run): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let asker = Asker::of(key, &connections, &request).await?;
    let by = if guards::has_user(&request) {
        "by the user who started it".into()
    } else {
        format!("with the key {}", asker.key.name)
    };
    runs::cancel(asker.key.project_id, &asker.find(&run).await?.run, &by).await?;

    Ok(Json(asker.view(&asker.find(&run).await?).await?))
}

pub async fn retry(
    key: Authenticated<ApiKey>,
    Params(run): Params<String>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    only_secret(&key, "try a run again")?;
    let asker = Asker::of(key, &connections, &request).await?;
    runs::retry(asker.key.project_id, &asker.find(&run).await?.run).await?;

    Ok(Json(asker.view(&asker.find(&run).await?).await?))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    approved: Option<bool>,
    reason: Option<String>,
}

pub async fn decide(
    key: Authenticated<ApiKey>,
    Params((run, name)): Params<(String, String)>,
    connections: Inject<ProjectConnections>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    only_secret(&key, "decide what agents ask")?;
    let example = r#"{"approved": false, "reason": "wrong prices"}"#;
    let answer: Answer = read_optional_body(&request, example)?;
    let decision = match answer.approved {
        Some(true) => Decision::Approved,
        Some(false) => Decision::Rejected {
            reason: answer.reason.unwrap_or_else(|| "no reason given".into()),
        },
        None => {
            return Err(ApiError::build(
                ErrorCode::InvalidBody,
                "The body doesn't say whether this is approved.",
                format!("Send JSON like `{example}`."),
            ));
        }
    };
    let asker = Asker::of(key, &connections, &request).await?;
    runs::decide(
        asker.key.project_id,
        &asker.find(&run).await?.run,
        &name,
        decision,
        &asker.key.name,
    )
    .await?;

    Ok(Json(asker.view(&asker.find(&run).await?).await?))
}
