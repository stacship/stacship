use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::http::handlers::teams::TeamView;
use crate::models::{AgentVersion, Project, ProjectPolicy, Team, User};
use crate::services::agent_versions;
use crate::services::usage;

/// `AgentVersion` in resources/js/types.ts
#[derive(Serialize)]
struct VersionView {
    id: u64,
    number: Option<i32>,
    agents: Vec<String>,
    key_name: String,
    deployed_at: Option<Timestamp>,
    active: bool,
    /// What going back to it would allow that a person has to agree to.
    needs_approval: Vec<String>,
}

pub async fn index(user: Authenticated<User>, team: Team, project: Project) -> laravel::Result<Page> {
    user.authorize(ProjectPolicy::view, &project).await?;
    let active = agent_versions::active(project.id).await?;
    let versions: Vec<_> = agent_versions::deployed(project.id)
        .await?
        .into_iter()
        .map(|version: AgentVersion| VersionView {
            active: Some(version.id) == project.agent_version_id,
            needs_approval: agent_versions::going_to(&project, active.as_ref(), &version)
                .plan
                .needs_approval,
            id: version.id,
            number: version.number,
            agents: version.agents.iter().map(|agent| agent.name.clone()).collect(),
            key_name: version.key_name,
            deployed_at: version.deployed_at,
        })
        .collect();

    Ok(inertia::render(
        "Projects/Agents",
        props! {
            "team" => TeamView::new(&user, &team).await?,
            project,
            "usage" => usage::this_month(&project).await?,
            "agents" => active.map(|version| version.agents).unwrap_or_default(),
            versions,
        },
    ))
}

/// Go back to a version, or forward again.
pub async fn activate(
    user: Authenticated<User>,
    project: Project,
    agent_version: AgentVersion,
) -> laravel::Result<Redirect> {
    user.authorize(ProjectPolicy::update, &project).await?;
    let number = agent_version.number.or_abort(404)?;
    agent_versions::roll_back(project.id, Some(number), true).await?;
    inertia::flash("toast", format!("Version {number} is active."))?;

    Ok(Redirect::back())
}

#[laravel::input]
#[validate(authorize(ProjectPolicy::update, route))]
pub struct Limit {
    /// In cents, up to ten million dollars. Without it, there is no limit.
    #[validate(between(0, 1_000_000_000))]
    cents: Option<i64>,
}

/// Change what the project's agents may spend on models in a month.
pub async fn limit(project: Project, Valid(form): Valid<Limit>) -> laravel::Result<Redirect> {
    usage::set_limit(&project, form.cents).await?;
    inertia::flash("toast", "Monthly limit saved.")?;

    Ok(Redirect::back())
}
