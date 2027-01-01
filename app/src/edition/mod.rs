//! What StacShip's own cloud does differently, such as plans and a website. Here it's the answer of a server that
//! someone runs for themselves. Nothing else in `src/` differs, so keep the names.

use std::net::IpAddr;

use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::Team;
use crate::services::limits::Used;
use crate::services::plans::{Limits, TeamPlan};
use crate::services::server_health::Problem;

pub const SIGN_UPS_A_DAY: Option<i64> = None;
pub const NO_ROOM: &str = "Nobody can sign up here without an invitation. Ask whoever runs this server.";
/// While sign-up is closed, everyone here was let in by someone who was. So a link from a team is enough for an account.
pub const TRUSTS_ITS_TEAMS: bool = true;
pub const SHARED_EMAILS_A_DAY: Option<u32> = None;
pub const LONG_AT_ONCE: Option<usize> = None;
pub const NEEDS_SERVER_COPY: bool = false;

/// What protects the server's memory has a limit, and the rest only gets one in the settings.
const LIMITS: Limits = Limits {
    projects: None,
    database: None,
    files: None,
    requests: None,
    computing: None,
    runs: 5,
    watchers: 500,
    connections: 4,
    database_time: None,
    written: None,
    kept: None,
    outside: None,
    emails: None,
    activity_days: 365,
    backup_days: 30,
};

/// There are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Plan {}

pub fn web(route: &mut Router) {
    route.get("/", home);
}

async fn home() -> Redirect {
    Redirect::to("/dashboard")
}

pub fn without_a_team() -> TeamPlan {
    TeamPlan::new(None, None::<Date>, LIMITS)
}

pub async fn plan_of(_team_id: u64) -> laravel::Result<TeamPlan> {
    Ok(without_a_team())
}

pub fn larger(_plan: &TeamPlan, _what: impl FnOnce(&Limits) -> Option<String>) -> String {
    String::new()
}

/// `None`, because only the projects of the team itself count.
pub async fn projects(_team: &Team) -> laravel::Result<Option<(Used, String)>> {
    Ok(None)
}

pub async fn check_sign_up(_robot_check: Option<&str>, _address: IpAddr) -> laravel::Result<()> {
    Ok(())
}

pub fn sign_up_page() -> Value {
    json!({})
}

pub async fn is_expected(_email: &str) -> laravel::Result<bool> {
    Ok(false)
}

pub async fn signed_up(_email: &str) -> laravel::Result<()> {
    Ok(())
}

pub fn problems() -> Vec<Problem> {
    Vec::new()
}

pub async fn prune() -> laravel::Result<u64> {
    Ok(0)
}
