//! Watching a project's runs, and deciding what their agents ask.

use laravel::http::sse::EventStream;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use laravel::workflow::Status;

use crate::errors::ApiError;
use crate::http::handlers::api::runs::last_event;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::runs::{self, Filter, PAGE, Run};
use crate::services::{agent_versions, run_events};
use crate::workflows::Decision;

/// The team, project and run in the address.
type Address = Params<(String, String, String)>;

pub async fn index(user: Authenticated<User>, team: Team, project: Project, request: Request) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let mut filter = Filter {
        limit: PAGE,
        ..Filter::default()
    };
    for (name, value) in form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "agent" if !value.is_empty() => filter.agent = Some(value.into()),
            "status" => filter.status = Status::from_name(&value),
            "before" => filter.before = value.parse().ok(),
            _ => {}
        }
    }
    let (runs, has_more) = runs::list(project.id, &filter).await?;
    let agents = agent_versions::active(project.id)
        .await?
        .map(|version| {
            version
                .agents
                .iter()
                .map(|agent| agent.name.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(inertia::render(
        "Projects/Runs",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            "waiting" => runs::waiting_for_people(project.id).await?,
            "filter" => serde_json::json!({
                "agent": filter.agent,
                "status": filter.status.map(|status| status.as_str()),
                "is_first_page": filter.before.is_none(),
            }),
            project,
            agents,
            runs,
            has_more,
        },
    ))
}

pub async fn show(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    Params((_, _, run)): Address,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let run = runs::find(project.id, &run).await?;

    Ok(inertia::render(
        "Projects/Run",
        props! { "team" => TeamView::new(&user, &team).await?, project, run },
    ))
}

/// What happens in the run, while it happens.
pub async fn events(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, run)): Address,
    request: Request,
) -> laravel::Result<EventStream> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let run = runs::find(project.id, &run).await?.run;
    let asked = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .find_map(|(name, value)| (name == "after").then(|| value.parse().ok())?);

    Ok(run_events::watch(
        run.id.parse()?,
        last_event(&request).or(asked).unwrap_or_default(),
    ))
}

/// The run, for someone who may act on it.
async fn managed(user: &User, project: &Project, run: &str) -> laravel::Result<Run> {
    user.authorize(ProjectPolicy::update, project).await?;

    Ok(runs::find(project.id, run).await?.run)
}

/// Back to the run, or with the reason why this can't be done.
fn back(result: laravel::Result<()>) -> laravel::Result<Redirect> {
    result.map_err(|error| ApiError::on_form(error, "run"))?;

    Ok(Redirect::back())
}

pub async fn cancel(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, run)): Address,
) -> laravel::Result<Redirect> {
    let run = managed(&user, &project, &run).await?;

    back(runs::cancel(project.id, &run, &format!("by {}", user.name)).await)
}

pub async fn retry(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, run)): Address,
) -> laravel::Result<Redirect> {
    let run = managed(&user, &project, &run).await?;

    back(runs::retry(project.id, &run).await)
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct Answer {
    /// Of the approval.
    #[validate(required)]
    name: String,
    approved: bool,
    #[validate(max_length(1000))]
    reason: Option<String>,
}

/// Approve or reject what an agent asks.
pub async fn decide(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, run)): Address,
    Valid(answer): Valid<Answer>,
) -> laravel::Result<Redirect> {
    let run = managed(&user, &project, &run).await?;
    let decision = match (answer.approved, answer.reason) {
        (true, _) => Decision::Approved,
        (false, Some(reason)) => Decision::Rejected { reason },
        (false, None) => invalid!(reason => "Say why, so the agent and its developers know."),
    };

    back(runs::decide(project.id, &run, &answer.name, decision, &user.name).await)
}
