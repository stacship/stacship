//! What a person's command line does with their projects. It can't delete one or approve a deploy: those stay in the
//! dashboard, because a coding agent uses the same login.

use laravel::http::Created;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::models::{Membership, Project, ProjectPolicy, Team, TeamPolicy, User};
use crate::services;

pub async fn index(user: Authenticated<User>) -> laravel::Result<Json<Value>> {
    let mut teams = Vec::new();
    for team in teams_of(&user).await? {
        let projects = team.projects().order_by(Project::name).get().await?;
        teams.push(json!({
            "slug": team.slug,
            "name": team.name,
            "role": team.role_of(&user).await?,
            "projects": projects.iter().map(describe).collect::<Vec<_>>(),
        }));
    }

    Ok(Json(json!({ "teams": teams })))
}

pub async fn show(user: Authenticated<User>, project: Project) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(Json(describe(&project)))
}

#[laravel::input]
#[validate(authenticated)]
pub struct NewProject {
    #[validate(required, max_length(100))]
    name: String,
    /// The team's slug. Only needed by people with more than one team.
    team: Option<String>,
}

/// Create a project. Its database is ready a moment later.
pub async fn store(user: Authenticated<User>, Valid(form): Valid<NewProject>) -> laravel::Result<Created<Value>> {
    services::dashboard_accounts::require_confirmed(&user)?;
    let teams = teams_of(&user).await?;
    let slugs = teams
        .iter()
        .map(|team| team.slug.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let team = match (&form.team, teams.as_slice()) {
        (Some(slug), teams) => teams.iter().find(|team| team.slug == *slug),
        (None, [team]) => Some(team),
        (None, _) => None,
    };
    let Some(team) = team else {
        return Err(if teams.is_empty() {
            ApiError::build(
                ErrorCode::InvalidBody,
                "You aren't in a team yet.",
                "Create a team in the dashboard first.",
            )
        } else {
            ApiError::build(
                ErrorCode::InvalidBody,
                "It isn't clear which team the project is for.",
                format!("Set `team` to one of: {slugs}."),
            )
        });
    };
    user.authorize(TeamPolicy::manage, team).await?;
    let project = services::projects::create(team, &form.name).await?;

    Ok(Created(describe(&project)))
}

async fn teams_of(user: &User) -> laravel::Result<Vec<Team>> {
    Team::query()
        .has_where(Team::memberships, Membership::user_id.eq(user.id))
        .order_by(Team::id)
        .get()
        .await
}

fn describe(project: &Project) -> Value {
    json!({ "reference": project.reference, "name": project.name, "status": project.status })
}
