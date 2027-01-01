//! Who did what, for the command line of a person who manages the team.

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::errors::{ApiError, ErrorCode};
use crate::models::{Project, ProjectPolicy, Team, TeamPolicy, User};
use crate::services::audit::{self, Filter};

pub async fn of_team(user: Authenticated<User>, team: Team, request: Request) -> laravel::Result<Json<Value>> {
    user.authorize(TeamPolicy::manage, &team).await?;

    answer(team.id, filter(request.uri().query().unwrap_or_default())?).await
}

pub async fn of_project(user: Authenticated<User>, project: Project, request: Request) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let filter = Filter {
        project: Some(project.reference),
        ..filter(request.uri().query().unwrap_or_default())?
    };

    answer(project.team_id, filter).await
}

async fn answer(team_id: u64, filter: Filter) -> laravel::Result<Json<Value>> {
    let (entries, has_more) = audit::of_team(team_id, &filter).await?;

    Ok(Json(json!({ "entries": entries, "has_more": has_more })))
}

fn filter(query: &str) -> laravel::Result<Filter> {
    let mut filter = Filter::default();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let fix = match name.as_ref() {
            "before" => {
                filter.before = value.parse().ok();
                if filter.before.is_some() {
                    continue;
                }
                "Use the ID of the last entry you got."
            }
            "limit" => {
                filter.limit = value.parse().unwrap_or_default();
                if (1..=100).contains(&filter.limit) {
                    continue;
                }
                "Use a number from 1 to 100."
            }
            _ => "Use `before` and `limit`.",
        };

        return Err(ApiError::build(
            ErrorCode::InvalidQuery,
            format!("`{name}={value}` can't be used for the activity."),
            fix,
        ));
    }

    Ok(filter)
}
