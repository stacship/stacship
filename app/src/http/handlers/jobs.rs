//! Watching a project's jobs, and what a person can do about one.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::errors::ApiError;
use crate::http::handlers::teams::TeamView;
use crate::models::{Project, ProjectPolicy, Team, User};
use crate::services::agent_versions;
use crate::services::project_jobs::{self, Filter, PAGE, STATUSES};
use crate::services::work_settings::Jobs;

/// The team, project and job in the address.
type Address = Params<(String, String, String)>;

pub async fn index(user: Authenticated<User>, team: Team, project: Project, request: Request) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let mut filter = Filter {
        limit: PAGE,
        ..Filter::default()
    };
    for (name, value) in form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "name" if !value.is_empty() => filter.name = Some(value.into()),
            "status" if STATUSES.contains(&value.as_ref()) => filter.status = Some(value.into()),
            "before" => filter.before = Some(value.into()),
            _ => {}
        }
    }
    let (jobs, has_more) = project_jobs::list(&project, &filter).await?;
    let mut names: Vec<String> = Jobs::of(&project).names().map(Into::into).collect();
    if let Some(version) = agent_versions::active(project.id).await? {
        names.extend(version.agents.iter().map(|agent| agent.name.clone()));
    }

    Ok(inertia::render(
        "Projects/Jobs",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            "filter" => serde_json::json!({
                "name": filter.name,
                "status": filter.status,
                "is_first_page": filter.before.is_none(),
            }),
            project,
            names,
            jobs,
            has_more,
        },
    ))
}

pub async fn show(
    user: Authenticated<User>,
    team: Team,
    project: Project,
    Params((_, _, job)): Address,
) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let job = project_jobs::find(&project, &job).await?;

    Ok(inertia::render(
        "Projects/Job",
        props! { "team" => TeamView::new(&user, &team).await?, project, job },
    ))
}

pub async fn cancel(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, job)): Address,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    project_jobs::cancel(project.id, &job)
        .await
        .map_err(|error| ApiError::on_form(error, "job"))?;

    Ok(Redirect::back())
}

pub async fn retry(
    user: Authenticated<User>,
    project: Project,
    Params((_, _, job)): Address,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    project_jobs::retry(project.id, &job)
        .await
        .map_err(|error| ApiError::on_form(error, "job"))?;

    Ok(Redirect::back())
}
