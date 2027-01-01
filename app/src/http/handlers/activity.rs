//! Who did what in a team.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::http::handlers::teams::TeamView;
use crate::models::{Project, Team, TeamPolicy, User};
use crate::services::audit::{self, Filter};
use crate::services::plans::TeamPlan;

pub async fn index(user: Authenticated<User>, team: Team, request: Request) -> laravel::Result<Page> {
    user.authorize(TeamPolicy::manage, &team).await?;
    let mut filter = Filter::default();
    for (name, value) in form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "project" if !value.is_empty() => filter.project = Some(value.into()),
            "before" => filter.before = value.parse().ok(),
            _ => {}
        }
    }
    let (entries, has_more) = audit::of_team(team.id, &filter).await?;
    let projects = team.projects().order_by(Project::name).get().await?;

    Ok(inertia::render(
        "Teams/Activity",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            entries,
            has_more,
            projects,
            "kept_days" => TeamPlan::of(&team).await?.limits.activity_days,
            "filter" => serde_json::json!({ "project": filter.project, "is_first_page": filter.before.is_none() }),
        },
    ))
}
