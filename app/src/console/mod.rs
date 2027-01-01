use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::mail::{self, Message};
use laravel::schedule::{self, Schedule};

use crate::models::{Project, Team, User};
use crate::services::heartbeats::Process;
use crate::services::project_connections::ProjectConnections;
use crate::services::provisioning::ProjectServer;
use crate::services::{
    audit, backups, dashboard_access, dashboard_accounts, deleted_projects, emails, failure_notices, file_cleaning,
    file_storage, kept_space, old_data, project_jobs, projects, restores, runs, server_alerts, server_health, sign_ups,
    signing_keys, suspensions,
};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    // What a command says ends up in the scheduler's log, which is JSON. Errors come through all the same...
    schedule.call(show_scheduler_runs).every_minute();
    // Runs whose worker stopped between saving a wake-up and queueing it...
    schedule.command("workflow:recover --quiet").every_five_minutes();
    // The details of finished runs stay for 30 days...
    schedule.command("workflow:prune --hours=720 --quiet").daily();
    schedule.command("runs:prune --quiet").daily();
    schedule.command("jobs:prune --quiet").daily();
    // Projects that have too much of it...
    schedule
        .command("runs:make-room --quiet")
        .every_five_minutes()
        .without_overlapping();
    schedule.command("auth:prune-tokens --quiet").daily();
    schedule.command("activity:prune --quiet").daily();
    schedule.command("old-data:prune --quiet").daily();
    // Projects saved by a server that stopped before starting their workflow...
    schedule.command("projects:recover --quiet").every_five_minutes();
    schedule.command("signing-keys:prune --quiet").daily();
    schedule
        .command("storage:compare --quiet")
        .daily()
        .without_overlapping();
    // Each project once a day. Looking every hour spreads them over the day...
    schedule.command("backups:run --quiet").hourly().without_overlapping();
    schedule.command("backups:test --quiet").weekly().without_overlapping();
}

/// Without it, `server:check` would say that the scheduler isn't running.
pub async fn show_scheduler_runs() -> laravel::Result<()> {
    Ok(Process::Scheduler.beat()?)
}

/// Look whether this server is well, and tell whoever runs it what isn't. Run it every minute, but not with the
/// scheduler, because it also notices when that one is gone.
#[command("server:check")]
pub async fn check_server(
    console: &mut Console,
    /// Only show what is wrong, and write to nobody.
    #[arg(long)]
    only_show: bool,
) -> laravel::Result<()> {
    let problems = server_alerts::problems(&server_health::look().await).await;
    for problem in &problems {
        let kind = if problem.is_serious { "SERIOUS: " } else { "" };
        console.error(format!("{kind}{}", problem.title));
        console.line(format!("  {}", problem.advice));
    }
    if problems.is_empty() {
        console.info("Everything is well.");
    }
    if !only_show {
        // Whoever isn't reached this way hears from the outside service, which then isn't called...
        server_alerts::tell(&problems).await?;
        server_alerts::call_outside(&problems).await?;
    }

    Ok(())
}

/// Print a link that makes an account for someone, also while sign-up is closed. No email is sent.
#[command("accounts:invite")]
pub async fn invite_account(
    console: &mut Console,
    /// The address of their account.
    email: String,
) -> laravel::Result<()> {
    let email =
        emails::normalize(&email).ok_or_else(|| laravel::Error::msg(format!("`{email}` isn't an email address")))?;
    if sign_ups::has_account(&email).await? {
        return Err(laravel::Error::msg(format!(
            "{email} has an account already. With a lost password, “Forgot password?” on the login page helps"
        )));
    }
    let url = sign_ups::link_for(&email)?;
    console.info(format!(
        "This link makes the account of {email}. It works once, for {} days:",
        sign_ups::LINK_DAYS
    ));
    match dashboard_access::through_a_tunnel(&url) {
        Some((tunnel, url)) => {
            console.line("The dashboard can only be opened on this server itself. On your own computer, first run:");
            console.line(format!("  {tunnel}"));
            console.line("Then open:");
            console.line(format!("  {url}"));
        }
        None => console.line(format!("  {url}")),
    }

    Ok(())
}

/// Send an email right now, to see whether the settings for emails are right.
#[command("emails:test")]
pub async fn test_emails(
    console: &mut Console,
    /// Who gets it.
    email: String,
) -> laravel::Result<()> {
    if !emails::are_sent() {
        return Err(laravel::Error::msg(
            "emails only end up in the log. Set MAIL_MAILER=smtp and the SMTP_ settings first",
        ));
    }
    let letter = Message::new()
        .subject("Emails from StacShip work")
        .text(format!("Emails from {} arrive.", laravel::config().app.url));
    mail::to(email.as_str()).send(letter).await?;
    console.info(format!(
        "The mail server took it. Look whether {email} got it, also among unwanted emails."
    ));

    Ok(())
}

/// Turn off the second factor of someone who lost their phone and their recovery codes. Make sure that it's really them.
#[command("accounts:reset-second-factor")]
pub async fn reset_second_factor(
    console: &mut Console,
    /// The address of their account.
    email: String,
) -> laravel::Result<()> {
    let user = User::first_where(User::email.eq(email.to_lowercase()))
        .await?
        .ok_or_else(|| laravel::Error::msg(format!("There is no account with {email}")))?;
    if !dashboard_accounts::reset_second_factor(&user).await? {
        console.info(format!("{email} has no second factor."));
        return Ok(());
    }
    console.info(format!(
        "{email} can log in with the password alone. We wrote them an email about it."
    ));

    Ok(())
}

/// Start the workflow of projects that are waiting for one, and of those that were deleted long enough ago.
#[command("projects:recover")]
pub async fn recover_projects(console: &mut Console) -> laravel::Result<()> {
    let removed = deleted_projects::remove_old().await?;
    let started = projects::recover().await? + restores::recover().await?;
    console.info(format!("Started {} workflows.", started + removed));

    Ok(())
}

/// Remove what is left of runs that `workflow:prune` removed, and old versions of agents.
#[command("runs:prune")]
pub async fn prune_runs(console: &mut Console) -> laravel::Result<()> {
    let (runs, versions) = runs::prune().await?;
    console.info(format!("Removed {runs} runs and {versions} versions of agents."));

    Ok(())
}

/// Remove the oldest runs and jobs of projects that have almost as many as they may.
#[command("runs:make-room")]
pub async fn make_room(console: &mut Console) -> laravel::Result<()> {
    let projects = kept_space::make_room().await?;
    console.info(format!("Made room in {projects} projects."));

    Ok(())
}

/// Remove jobs that ended more than 30 days ago.
#[command("jobs:prune")]
pub async fn prune_jobs(console: &mut Console) -> laravel::Result<()> {
    let removed = project_jobs::prune().await?;
    failure_notices::prune().await?;
    console.info(format!("Removed {removed} jobs."));

    Ok(())
}

/// Remove entries of "Activity" that are older than the team's plan keeps them.
#[command("activity:prune")]
pub async fn prune_activity(console: &mut Console) -> laravel::Result<()> {
    let removed = audit::prune().await?;
    console.info(format!("Removed {removed} entries."));

    Ok(())
}

/// Stop everything of a team at once: its keys, agents, jobs, public files and webhooks. Nothing is deleted.
#[command("teams:suspend")]
pub async fn suspend_team(
    console: &mut Console,
    server: Inject<ProjectServer>,
    /// The team's slug, as in the address of its pages.
    team: String,
    /// Why, in a sentence that its people read, such as "It sent unwanted emails."
    #[arg(long)]
    why: String,
) -> laravel::Result<()> {
    let team = find_team(&team).await?;
    let projects = suspensions::suspend(&server, &team, &why).await?;
    console.info(format!(
        "{} is suspended, with {projects} projects. Its people were told.",
        team.name
    ));

    Ok(())
}

/// Let a suspended team go on.
#[command("teams:resume")]
pub async fn resume_team(
    console: &mut Console,
    /// The team's slug, as in the address of its pages.
    team: String,
) -> laravel::Result<()> {
    let team = find_team(&team).await?;
    let projects = suspensions::resume(&team).await?;
    console.info(format!("{} goes on, with {projects} projects.", team.name));

    Ok(())
}

pub(crate) async fn find_team(slug: &str) -> laravel::Result<Team> {
    Team::query()
        .filter(Team::slug.eq(slug))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg(format!("There is no team `{slug}`")))
}

/// Remove old entries that may have personal data in them, such as failed work of StacShip itself.
#[command("old-data:prune")]
pub async fn prune_old_data(console: &mut Console) -> laravel::Result<()> {
    let removed = old_data::prune().await?;
    console.info(format!("Removed {removed} old entries."));

    Ok(())
}

/// Bring the databases of older projects to what this version of StacShip needs. Run it after `migrate`.
#[command("projects:upgrade")]
pub async fn upgrade_projects(console: &mut Console, server: Inject<ProjectServer>) -> laravel::Result<()> {
    let mut failed = 0;
    for project in projects::outdated().await? {
        // One that fails stays as it was, and mustn't keep the others waiting...
        match projects::upgrade(&server, project.id).await {
            Ok(true) => console.info(format!("Upgraded {}.", project.reference)),
            Ok(false) => {}
            Err(error) => {
                failed += 1;
                console.error(format!("{} stays as it was: {error:#}", project.reference));
            }
        }
    }
    if failed > 0 {
        return Err(laravel::Error::msg(format!(
            "{failed} projects weren't upgraded. Run this again once the problem is solved"
        )));
    }
    console.info("Every project is up to date.");

    Ok(())
}

/// Remove uploads that nobody finished, and files that were replaced or deleted.
#[command("storage:clean")]
pub async fn clean_storage(console: &mut Console, connections: Inject<ProjectConnections>) -> laravel::Result<()> {
    let removed = file_cleaning::clean(&connections).await?;
    console.info(format!("Removed {removed} files."));

    Ok(())
}

/// Compare every project's files with what is in the storage, and remove what nobody uses.
#[command("storage:compare")]
pub async fn compare_storage(console: &mut Console, connections: Inject<ProjectConnections>) -> laravel::Result<()> {
    let found = file_cleaning::compare(&connections).await?;
    file_cleaning::clean(&connections).await?;
    console.info(format!(
        "Found {} unused files, {} that nobody knew and {} that are lost.",
        found.unused, found.strays, found.lost
    ));

    Ok(())
}

/// Copy the databases of projects that changed since their last copy a day ago, and remove copies that are too old.
#[command("backups:run")]
pub async fn run_backups(console: &mut Console, server: Inject<ProjectServer>) -> laravel::Result<()> {
    if !file_storage::is_configured() {
        console.info("There is no storage for backups. Set `AWS_BUCKET` and the other `AWS_` settings.");
        return Ok(());
    }
    let done = backups::run(&server).await?;
    console.info(format!(
        "Copied {} projects. {} hadn't changed. Removed {} old copies.",
        done.copied, done.unchanged, done.removed
    ));
    if done.failed > 0 {
        return Err(laravel::Error::msg(format!(
            "{} projects couldn't be copied. The log says why, and it's tried again in an hour",
            done.failed
        )));
    }

    Ok(())
}

/// Restore one backup next to its project, and compare every row. The project isn't touched.
#[command("backups:test")]
pub async fn test_backup(
    console: &mut Console,
    server: Inject<ProjectServer>,
    /// The reference of a project. Otherwise it's the one whose turn it is.
    project: Option<String>,
) -> laravel::Result<()> {
    match backups::test(&server, project.as_deref()).await? {
        Some(project) => console.info(format!("The backup of {project} can be restored, with every row.")),
        None => console.info("There is no backup to test."),
    }

    Ok(())
}

/// Let browsers upload files to the storage. Run it once after setting `AWS_BUCKET`.
#[command("storage:prepare")]
pub async fn prepare_storage(console: &mut Console) -> laravel::Result<()> {
    file_storage::prepare().await?;
    console.info("The storage takes uploads from browsers now.");

    Ok(())
}

/// Remove signing keys whose last token has expired.
#[command("signing-keys:prune")]
pub async fn prune_signing_keys(console: &mut Console) -> laravel::Result<()> {
    let removed = signing_keys::prune().await?;
    console.info(format!("Removed {removed} signing keys."));

    Ok(())
}

/// Replace the key that signs the tokens of a project's users.
#[command("signing-keys:rotate")]
pub async fn rotate_signing_key(
    console: &mut Console,
    /// The project's reference.
    project: String,
    /// Refuse every token of the old key now. For a key that someone else may know.
    #[arg(long)]
    at_once: bool,
) -> laravel::Result<()> {
    let project = Project::query()
        .filter(Project::reference.eq(&project))
        .first_or_fail()
        .await?;
    let start = signing_keys::rotate(project.id, at_once).await?;
    console.info(format!("The new key signs from {start}."));

    Ok(())
}
