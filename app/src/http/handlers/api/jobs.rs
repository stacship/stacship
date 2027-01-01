//! Queueing jobs, following them, and doing them as a worker or server of the customer.

use laravel::http::Created;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::http::handlers::api::{idempotency_key, read_body, read_optional_body};
use crate::models::{ApiKey, Project};
use crate::services::project_database::Caller;
use crate::services::project_jobs::{self, Filter, NewJob, Outcome, PAGE, STATUSES, Source};

const COMPLETE: &str = r#"{"attempt": 1, "result": {"pages": 3}}` or `{"attempt": 1, "error": "The printer is off."}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    name: String,
    #[serde(default)]
    input: Option<Value>,
    run_at: Option<Timestamp>,
    #[serde(default)]
    priority: i16,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Claim {
    names: Option<Vec<String>>,
    limit: i64,
}

impl Default for Claim {
    fn default() -> Self {
        Self { names: None, limit: 1 }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Heartbeat {
    attempt: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    attempt: i32,
    #[serde(default)]
    result: Option<Value>,
    error: Option<String>,
}

async fn details(project: &Project, id: &str) -> laravel::Result<Value> {
    Ok(serde_json::to_value(project_jobs::find(project, id).await?)?)
}

async fn project(key: &ApiKey) -> laravel::Result<Project> {
    Project::find_or_fail(key.project_id).await
}

/// Put a job in the queue. The same `Idempotency-Key` gives the job that's already there.
pub async fn store(key: Authenticated<ApiKey>, request: Request) -> laravel::Result<Response> {
    let start: Start = read_body(&request, r#"{"name": "send-invoice", "input": {"order": 42}}"#)?;
    let input = start.input.unwrap_or_else(|| json!({}));
    let (id, is_new) = project_jobs::enqueue(
        key.project_id,
        &NewJob {
            name: &start.name,
            input: &input,
            caller: &Caller::Service,
            source: Source::Key(&key.name),
            run_at: start.run_at,
            priority: start.priority,
            once: idempotency_key(&request)?,
        },
    )
    .await?;
    let view = details(&project(&key).await?, &id).await?;

    Ok(if is_new {
        Created(view).into_response()
    } else {
        Json(view).into_response()
    })
}

/// The newest jobs first.
pub async fn index(key: Authenticated<ApiKey>, request: Request) -> laravel::Result<Json<Value>> {
    let filter = filter(request.uri().query().unwrap_or_default())?;
    let (jobs, has_more) = project_jobs::list(&project(&key).await?, &filter).await?;

    Ok(Json(json!({ "jobs": jobs, "has_more": has_more })))
}

fn filter(query: &str) -> laravel::Result<Filter> {
    let mut filter = Filter {
        limit: PAGE,
        ..Filter::default()
    };
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let fix = match name.as_ref() {
            "name" => {
                filter.name = Some(value.into());
                continue;
            }
            "status" if STATUSES.contains(&value.as_ref()) => {
                filter.status = Some(value.into());
                continue;
            }
            "status" => "Use `queued`, `running`, `succeeded`, `dead` or `cancelled`.",
            "before" => {
                filter.before = Some(value.into());
                continue;
            }
            "limit" => {
                filter.limit = value.parse().unwrap_or_default();
                if (1..=100).contains(&filter.limit) {
                    continue;
                }
                "Use a number from 1 to 100."
            }
            _ => "Use `name`, `status`, `before` and `limit`.",
        };

        return Err(ApiError::build(
            ErrorCode::InvalidQuery,
            format!("`{name}={value}` isn't a filter for jobs."),
            fix,
        ));
    }

    Ok(filter)
}

pub async fn show(key: Authenticated<ApiKey>, Params(job): Params<String>) -> laravel::Result<Json<Value>> {
    Ok(Json(details(&project(&key).await?, &job).await?))
}

pub async fn cancel(key: Authenticated<ApiKey>, Params(job): Params<String>) -> laravel::Result<Json<Value>> {
    project_jobs::cancel(key.project_id, &job).await?;

    Ok(Json(details(&project(&key).await?, &job).await?))
}

pub async fn retry(key: Authenticated<ApiKey>, Params(job): Params<String>) -> laravel::Result<Json<Value>> {
    project_jobs::retry(key.project_id, &job).await?;

    Ok(Json(details(&project(&key).await?, &job).await?))
}

/// Give a worker jobs to do. An empty list means that there is nothing now.
pub async fn claim(key: Authenticated<ApiKey>, request: Request) -> laravel::Result<Json<Value>> {
    let Claim { names, limit } = read_optional_body(&request, r#"{"names": ["render-video"], "limit": 1}"#)?;
    let jobs = project_jobs::claim(&project(&key).await?, names.as_deref(), limit).await?;

    Ok(Json(json!({ "jobs": jobs })))
}

pub async fn heartbeat(
    key: Authenticated<ApiKey>,
    Params(job): Params<String>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Heartbeat { attempt } = read_body(&request, r#"{"attempt": 1}"#)?;
    let lease_until = project_jobs::heartbeat(&project(&key).await?, &job, attempt).await?;

    Ok(Json(json!({ "lease_until": lease_until })))
}

/// Report how an attempt ended.
pub async fn complete(
    key: Authenticated<ApiKey>,
    Params(job): Params<String>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let report: Report = read_body(&request, COMPLETE)?;
    let project = project(&key).await?;
    match (report.result, report.error) {
        (Some(_), Some(_)) => {
            return Err(ApiError::build(
                ErrorCode::InvalidBody,
                "This has a result and also an error.",
                format!("Send only one of them, like `{COMPLETE}`."),
            ));
        }
        (None, Some(error)) => {
            project_jobs::fail(&project, &job, report.attempt, Outcome::Failed, &error).await?;
        }
        (result, None) => {
            let result = result.unwrap_or_default().to_string();
            project_jobs::succeed(project.id, &job, report.attempt, &result).await?;
        }
    }
    // A key that only does jobs mustn't see more of them than it was given...
    let job = project_jobs::find(&project, &job).await?.job;

    Ok(Json(
        json!({ "id": job.id, "status": job.status, "run_at": job.run_at }),
    ))
}
