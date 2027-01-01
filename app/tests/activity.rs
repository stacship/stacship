//! "Activity": every change leaves an entry, nobody can change one, and only the right people read it. Start the S3
//! server with `scripts/dev-storage.sh start`, and run `scripts/build-example-agent.sh` first.

mod support;

use std::collections::BTreeSet;

use app::mail::{ConfirmNewAddress, TeamInvitation};
use app::models::{
    AgentVersion, Deploy, Invitation, KeyKind, Membership, Project, ProjectRestore, ProjectStatus, RestoreStatus, Role,
    Scope, Team, User,
};
use app::models::{BackupDetails, BackupReason, ProjectBackup};
use app::services::audit;
use app::services::project_database::Caller;
use app::services::project_jobs::{self, NewJob, Source};
use app::services::work_settings::Jobs;
use app::services::{api_keys, projects, sign_ups, teams};
use laravel::auth::{PersonalAccessToken, ResetPasswordEmail, TwoFactorCredentials, VerificationEmail};
use laravel::db;
use laravel::db::Json;
use laravel::mail::{self, MailFake};
use laravel::model::create;
use laravel::str::uuid7;
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use laravel::time::{Timestamp, ToSpan};
use laravel::workflow;
use serde_json::{Value, json};
use support::edition;
use support::people::Shop;
use support::shop::{deploy, started, wait_an_hour};
use support::storage::with_storage;
use support::{Server, login, openapi, ready_project};

/// Of `User::factory()`.
const PASSWORD: &str = "password";
const NEW_PASSWORD: &str = "a-password-that-nobody-may-see";
const SECRET: &str = "a-secret-that-nobody-may-see";
const SQL: &str = "UPDATE notes SET body = 'private words'";

/// What leaves no entry, and why.
const WITHOUT_ENTRY: &[(&str, &str)] = &[
    ("POST /broadcasting/auth", "it only watches"),
    ("POST /_workflow/resume", "it needs a link that StacShip never makes"),
    ("POST /logout", "it only ends a session"),
    ("POST /forgot-password", "it only sends an email"),
    ("POST /verify-email", "it only sends an email"),
    (
        "PUT /account/email",
        "it only sends an email, and the link in it leaves one",
    ),
    ("POST /account/second-factor", "nothing counts until the first code"),
    ("POST /api/v1/login", "a person has to approve it, and that leaves one"),
    ("POST /api/v1/login/finish", "it only collects what a person approved"),
    (
        "PUT /api/v1/agents/files/{sha256}",
        "nothing runs it until it's deployed",
    ),
    // What apps do all day with a key...
    ("POST /api/v1/data/{table}", "rows"),
    ("PATCH /api/v1/data/{table}", "rows"),
    ("DELETE /api/v1/data/{table}", "rows"),
    ("POST /api/v1/live", "it only watches"),
    ("POST /api/v1/storage/{bucket}", "files"),
    ("DELETE /api/v1/storage/{bucket}/{*path}", "files"),
    ("POST /api/v1/uploads/{upload}", "files"),
    ("POST /api/v1/agents/{agent}/runs", "runs"),
    ("POST /api/v1/runs/{run}/cancel", "runs"),
    ("POST /api/v1/runs/{run}/retry", "runs"),
    ("POST /api/v1/jobs", "jobs"),
    ("POST /api/v1/jobs/claim", "jobs"),
    ("POST /api/v1/jobs/{job}/cancel", "jobs"),
    ("POST /api/v1/jobs/{job}/retry", "jobs"),
    ("POST /api/v1/jobs/{job}/heartbeat", "jobs"),
    ("POST /api/v1/jobs/{job}/complete", "jobs"),
    ("POST /api/v1/webhooks/{webhook}/test", "jobs"),
    ("POST /api/v1/auth/users", "the app's users"),
    ("PATCH /api/v1/auth/users/{user}", "the app's users"),
    ("DELETE /api/v1/auth/users/{user}", "the app's users"),
    ("POST /hooks/{project}/{webhook}", "what other services send"),
];

/// They change something although they're links.
const LINKS: [&str; 2] = ["GET /verify-email/{id}/{hash}", "GET /account/email/{from}/{email}"];

enum Who<'a> {
    Browser(&'a User),
    /// With the token of `support::login`.
    Terminal(&'a User, &'a str),
    /// With its name.
    Key(&'a str, &'a str),
}

impl Who<'_> {
    fn sends(&self, request: TestRequest) -> TestRequest {
        match self {
            Self::Browser(user) => request.acting_as(*user),
            Self::Terminal(_, token) | Self::Key(token, _) => request.token(token),
        }
    }

    /// As an entry has it: the kind, the name, and the login of a command line.
    fn known_as(&self) -> (&str, &str, Option<&str>) {
        match self {
            Self::Browser(user) => ("person", &user.name, None),
            Self::Terminal(user, _) => ("person", &user.name, Some("laptop")),
            Self::Key(key, name) => ("key", name, Some(&key[key.len() - 4..])),
        }
    }
}

/// Goes through the routes, and remembers which ones left their entry.
struct Walk<'a> {
    app: &'a Application,
    left_one: BTreeSet<String>,
    last: i64,
    /// What may be in no entry.
    hidden: Vec<String>,
}

impl Walk<'_> {
    async fn go(
        &mut self,
        route: &str,
        parameters: &[&str],
        who: Who<'_>,
        body: Value,
        action: &str,
    ) -> laravel::Result<TestResponse> {
        let (method, uri) = route.split_once(' ').unwrap();
        let mut parameters = parameters.iter();
        let address: Vec<_> = uri
            .split('/')
            .map(|part| match part.starts_with('{') {
                true => *parameters.next().unwrap(),
                false => part,
            })
            .collect();
        // The rest is the query...
        let address = address.join("/") + parameters.next().copied().unwrap_or_default();
        let request = match method {
            "POST" => self.app.post(&address),
            "PUT" => self.app.put(&address),
            "PATCH" => self.app.patch(&address),
            _ => self.app.delete(&address),
        };
        let request = if body.is_null() { request } else { request.json(body) };
        let response = who.sends(request).await;
        self.check(route, &who, &response, action).await?;

        Ok(response)
    }

    async fn check(
        &mut self,
        route: &str,
        who: &Who<'_>,
        response: &TestResponse,
        action: &str,
    ) -> laravel::Result<()> {
        let entries = db::query!(
            "SELECT id, action, actor_kind, actor_name, actor_via, ip FROM activity WHERE id > {self.last} ORDER BY id"
        )
        .select()
        .await?;
        let mut found = false;
        for entry in &entries {
            self.last = entry.try_get("id")?;
            let (kind, name): (String, String) = (entry.try_get("actor_kind")?, entry.try_get("actor_name")?);
            let via: Option<String> = entry.try_get("actor_via")?;
            assert_eq!(
                (kind.as_str(), name.as_str(), via.as_deref()),
                who.known_as(),
                "{route}"
            );
            assert!(
                entry.try_get::<Option<String>>("ip")?.is_some(),
                "{route} has no address"
            );
            found |= entry.try_get::<String>("action")? == action;
        }
        assert!(found, "{route} left no {action}: {}", response.text());
        self.left_one.insert(route.into());

        Ok(())
    }

    /// Every route that changes something has to be in one of the two lists.
    fn assert_complete(&self) {
        let changing: BTreeSet<String> = self
            .app
            .routes()
            .iter()
            // What the app's users do with their own accounts is the customer's...
            .filter(|route| !route.uri.starts_with("/api/v1/auth/") || route.uri.starts_with("/api/v1/auth/users"))
            .flat_map(|route| {
                route
                    .methods
                    .iter()
                    .map(move |method| format!("{method} {}", route.uri))
            })
            .filter(|route| !["GET ", "HEAD "].iter().any(|method| route.starts_with(method)))
            .chain(LINKS.map(String::from))
            .collect();
        let without: BTreeSet<String> = WITHOUT_ENTRY
            .iter()
            .chain(edition::WITHOUT_ENTRY)
            .map(|(route, _)| (*route).into())
            .collect();
        let known: BTreeSet<String> = self.left_one.union(&without).cloned().collect();
        assert_eq!(self.left_one.intersection(&without).next(), None);
        let missing: Vec<_> = changing.difference(&known).collect();
        assert!(
            missing.is_empty(),
            "nobody checked whether these leave an entry: {missing:#?}"
        );
        let gone: Vec<_> = known.difference(&changing).collect();
        assert!(gone.is_empty(), "there are no such routes: {gone:#?}");
    }
}

/// The address without its host, as a browser requests it.
fn path(url: &str) -> String {
    let start = url.find("://").unwrap() + 3;
    url[start + url[start..].find('/').unwrap()..].to_owned()
}

/// A project with a file storage and agents, and those who change it.
struct Stage<'a> {
    app: &'a Application,
    mail: MailFake,
    shop: Shop<'a>,
    team: Team,
    owner: User,
    token: String,
    key: String,
}

impl Stage<'_> {
    fn me(&self) -> Who<'_> {
        Who::Browser(&self.owner)
    }

    fn terminal(&self) -> Who<'_> {
        Who::Terminal(&self.owner, &self.token)
    }

    fn robot(&self) -> Who<'_> {
        Who::Key(&self.key, "Robot")
    }

    /// The team and the project of an address in the dashboard.
    fn place(&self) -> [&str; 2] {
        [&self.team.slug, &self.shop.project.reference]
    }
}

fn within(method: &str, rest: &str) -> String {
    format!("{method} /teams/{{team}}/projects/{{project}}{rest}")
}

fn remote(method: &str, rest: &str) -> String {
    format!("{method} /api/v1/projects/{{project}}{rest}")
}

#[laravel::test(app = with_storage)]
async fn every_change_leaves_an_entry(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let team = Team::find_or_fail(shop.project.team_id).await?;
    edition::make_room(&team).await?;
    let owner = team.memberships().first_or_fail().await?;
    let owner = User::find_or_fail(owner.user_id).await?;
    let everything = [
        Scope::DataRead,
        Scope::DataWrite,
        Scope::Deploy,
        Scope::RunAgents,
        Scope::ApproveAgents,
        Scope::ReadJobs,
        Scope::QueueJobs,
    ];
    let on = Stage {
        app: &app,
        mail,
        team,
        token: login(&owner).await?,
        key: api_keys::create(&shop.project, "Robot", KeyKind::Secret, &everything, None)
            .await?
            .1,
        owner,
        shop,
    };
    let mut walk = Walk {
        app: &app,
        left_one: BTreeSet::new(),
        last: db::query!("SELECT coalesce(max(id), 0) FROM activity")
            .scalar::<i64>()
            .await?
            .unwrap(),
        hidden: vec![on.key.clone(), on.token.clone(), on.shop.secret.clone()],
    };
    walk.hidden
        .extend([NEW_PASSWORD, SECRET, "private words"].map(String::from));

    // A test's thread has little space, and one function with all of it takes too much...
    Box::pin(walk_accounts(&mut walk, &on)).await?;
    Box::pin(walk_command_line(&mut walk, &on)).await?;
    Box::pin(walk_teams(&mut walk, &on)).await?;
    Box::pin(walk_projects(&mut walk, &on)).await?;
    Box::pin(walk_backups(&mut walk, &on)).await?;
    Box::pin(walk_keys_and_secrets(&mut walk, &on)).await?;
    Box::pin(walk_database(&mut walk, &on)).await?;
    Box::pin(walk_users_and_files(&mut walk, &on)).await?;
    Box::pin(walk_jobs(&mut walk, &on)).await?;
    Box::pin(walk_agents(&mut walk, &on)).await?;
    walk.go(
        "DELETE /api/v1/login",
        &[],
        on.terminal(),
        Value::Null,
        "account.command_line_removed",
    )
    .await?;
    walk.assert_complete();

    let all = db::query!("SELECT string_agg(activity::text, ' ') FROM activity")
        .scalar::<String>()
        .await?
        .unwrap();
    for secret in &walk.hidden {
        assert!(!all.contains(secret.as_str()), "a secret is in an entry");
    }

    server.remove().await
}

async fn walk_accounts(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let link = path(&sign_ups::link_for("cleo@example.com")?);
    let form = json!({ "name": "Cleo", "password": NEW_PASSWORD });
    let response = on.app.post(&link).json(form).await;
    let cleo = User::first_where(User::email.eq("cleo@example.com")).await?.unwrap();
    walk.check(
        "POST /welcome/{email}",
        &Who::Browser(&cleo),
        &response,
        "account.created",
    )
    .await?;
    on.app.post("/logout").await;

    let form = json!({ "name": "Ada", "email": "ada@example.com", "password": NEW_PASSWORD });
    let response = on.app.post("/register").json(form).await;
    let ada = User::first_where(User::email.eq("ada@example.com")).await?.unwrap();
    let route = "POST /register";
    walk.check(route, &Who::Browser(&ada), &response, "account.created")
        .await?;
    let link = path(&on.mail.queued::<VerificationEmail>()[0].mailable().url);
    let response = on.app.get(&link).acting_as(&ada).await;
    walk.check(LINKS[0], &Who::Browser(&ada), &response, "account.address_confirmed")
        .await?;
    let ada = ada.fresh().await?.unwrap();
    let form = json!({ "email": ada.email, "password": NEW_PASSWORD });
    let response = on.app.post("/login").json(form).await;
    walk.check("POST /login", &Who::Browser(&ada), &response, "account.logged_in")
        .await?;
    on.app
        .post("/forgot-password")
        .json(json!({ "email": ada.email }))
        .await;
    let reset = on.mail.queued::<ResetPasswordEmail>()[0].mailable().token.clone();
    let form = json!({ "token": reset, "email": ada.email, "password": PASSWORD });
    let response = on.app.post("/reset-password").json(form).await;
    walk.hidden.push(reset);
    walk.check(
        "POST /reset-password",
        &Who::Browser(&ada),
        &response,
        "account.password_reset",
    )
    .await?;

    let credentials = TwoFactorCredentials::generate()?;
    walk.hidden.push(credentials.recovery_codes()[0].to_string());
    let careful = create!(User::factory() { two_factor: &credentials }).await?;
    let form = json!({ "email": careful.email, "password": PASSWORD });
    let asked = on.app.post("/login").json(form).await;
    let response = on
        .app
        .post("/two-factor-challenge")
        .with_cookies_from(&asked)
        .json(json!({ "code": credentials.current_code() }))
        .await;
    let route = "POST /two-factor-challenge";
    walk.check(route, &Who::Browser(&careful), &response, "account.logged_in")
        .await?;
    let password = json!({ "current_password": PASSWORD });
    let route = "/account/second-factor";
    let careful = careful.fresh().await?.unwrap();
    let by = || Who::Browser(&careful);
    walk.go(
        &format!("PATCH {route}"),
        &[],
        by(),
        password.clone(),
        "account.recovery_codes_replaced",
    )
    .await?;
    let careful = careful.fresh().await?.unwrap();
    walk.go(
        &format!("DELETE {route}"),
        &[],
        Who::Browser(&careful),
        password.clone(),
        "account.second_factor_off",
    )
    .await?;
    let ada = ada.fresh().await?.unwrap();
    let started_it = on.app.post(route).acting_as(&ada).json(password.clone()).await;
    let page = on.app.get(route).acting_as(&ada).with_cookies_from(&started_it).await;
    let setup_key = page
        .assert_inertia()
        .prop("setup.key")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let response = on
        .app
        .put(route)
        .acting_as(&ada)
        .with_cookies_from(&started_it)
        .json(json!({ "code": started_it.two_factor_code() }))
        .await;
    walk.hidden.push(setup_key);
    let route = "PUT /account/second-factor";
    walk.check(route, &Who::Browser(&ada), &response, "account.second_factor_on")
        .await?;

    let form = json!({ "name": "Ada Lovelace" });
    walk.go("PUT /account", &[], Who::Browser(&ada), form, "account.renamed")
        .await?;
    let form = json!({ "failures": false });
    walk.go(
        "PUT /account/notices",
        &[],
        Who::Browser(&ada),
        form,
        "account.emails_changed",
    )
    .await?;
    let mut ada = ada.fresh().await?.unwrap();
    // The entry of a request has the name from before it...
    let form = json!({ "email": "ada@lovelace.example", "current_password": PASSWORD });
    on.app.put("/account/email").acting_as(&ada).json(form).await;
    let link = path(&on.mail.queued::<ConfirmNewAddress>()[0].mailable().url);
    let response = on.app.get(&link).acting_as(&ada).await;
    walk.check(LINKS[1], &Who::Browser(&ada), &response, "account.address_changed")
        .await?;
    ada = ada.fresh().await?.unwrap();
    let form = json!({ "current_password": PASSWORD, "password": NEW_PASSWORD });
    walk.go(
        "PUT /account/password",
        &[],
        Who::Browser(&ada),
        form,
        "account.password_changed",
    )
    .await?;

    Ok(())
}

async fn walk_command_line(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let waiting = on
        .app
        .post("/api/v1/login")
        .json(json!({ "name": "laptop" }))
        .await
        .json();
    let form = json!({ "code": waiting["code"], "approve": true });
    walk.go("POST /cli", &[], on.me(), form, "account.command_line_added")
        .await?;
    let second = PersonalAccessToken::create(&on.owner, "tablet").await?;
    let id = PersonalAccessToken::of(&on.owner)
        .await?
        .iter()
        .find(|token| token.name == "tablet")
        .unwrap()
        .id
        .to_string();
    walk.hidden.push(second.plain_text().to_owned());
    walk.go(
        "DELETE /cli/{id}",
        &[&id],
        on.me(),
        Value::Null,
        "account.command_line_removed",
    )
    .await?;

    Ok(())
}

async fn walk_teams(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    // From `walk_accounts`...
    let ada = User::first_where(User::email.eq("ada@lovelace.example"))
        .await?
        .unwrap();
    let slug = on.team.slug.as_str();
    walk.go("POST /teams", &[], on.me(), json!({ "name": "Side" }), "team.created")
        .await?;
    let side = Team::first_where(Team::name.eq("Side")).await?.unwrap();
    let form = json!({ "name": "Main" });
    walk.go("PUT /teams/{team}", &[slug], on.me(), form, "team.renamed")
        .await?;
    let invite = json!({ "email": ada.email, "role": "viewer" });
    let route = "POST /teams/{team}/invitations";
    walk.go(route, &[slug], on.me(), invite.clone(), "member.invited")
        .await?;
    let invitation = Invitation::query().first_or_fail().await?.id.to_string();
    let route = "DELETE /teams/{team}/invitations/{invitation}";
    walk.go(
        route,
        &[slug, &invitation],
        on.me(),
        Value::Null,
        "member.invitation_cancelled",
    )
    .await?;
    let route = "POST /teams/{team}/invitations";
    walk.go(route, &[slug], on.me(), invite, "member.invited").await?;
    let link = path(&on.mail.queued::<TeamInvitation>().last().unwrap().mailable().url);
    walk.hidden.push(link.split_once("signature=").unwrap().1.to_owned());
    let response = on.app.post(&link).acting_as(&ada).await;
    let route = "POST /invitations/{invitation}";
    walk.check(route, &Who::Browser(&ada), &response, "member.joined")
        .await?;
    let member = on
        .team
        .memberships()
        .filter(Membership::user_id.eq(ada.id))
        .first_or_fail()
        .await?;
    let place = [slug, &member.id.to_string()];
    let route = "/teams/{team}/members/{membership}";
    let form = json!({ "role": "admin" });
    walk.go(&format!("PUT {route}"), &place, on.me(), form, "member.role_changed")
        .await?;
    walk.go(
        &format!("DELETE {route}"),
        &place,
        on.me(),
        Value::Null,
        "member.removed",
    )
    .await?;
    walk.go(
        "DELETE /teams/{team}",
        &[&side.slug],
        on.me(),
        Value::Null,
        "team.deleted",
    )
    .await?;
    let route = "DELETE /account";
    walk.go(
        route,
        &[],
        Who::Browser(&ada),
        json!({ "current_password": NEW_PASSWORD }),
        "account.deleted",
    )
    .await?;

    Ok(())
}

async fn walk_projects(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let slug = on.team.slug.as_str();
    let password = json!({ "current_password": PASSWORD });
    {
        let _workflows = workflow::fake();
        let form = json!({ "name": "Second" });
        walk.go("POST /teams/{team}/projects", &[slug], on.me(), form, "project.created")
            .await?;
        let form = json!({ "name": "Third", "team": slug });
        walk.go("POST /api/v1/projects", &[], on.terminal(), form, "project.created")
            .await?;
        let second = Project::first_where(Project::name.eq("Second")).await?.unwrap();
        let place = [slug, second.reference.as_str()];
        let route = "/teams/{team}/projects/{project}";
        let form = json!({ "name": "Zweites" });
        walk.go(&format!("PUT {route}"), &place, on.me(), form, "project.renamed")
            .await?;
        projects::change_status(second.id, &[ProjectStatus::Provisioning], ProjectStatus::Failed).await?;
        walk.go(
            &format!("POST {route}/provision"),
            &place,
            on.me(),
            Value::Null,
            "project.retried",
        )
        .await?;
        projects::change_status(second.id, &[ProjectStatus::Provisioning], ProjectStatus::Failed).await?;
        walk.go(
            &format!("DELETE {route}"),
            &place,
            on.me(),
            password.clone(),
            "project.deleted",
        )
        .await?;
        let route = format!("{route}/deletion");
        projects::change_status(second.id, &[ProjectStatus::Deleting], ProjectStatus::Deleted).await?;
        walk.go(
            &format!("PUT {route}"),
            &place,
            on.me(),
            Value::Null,
            "project.brought_back",
        )
        .await?;
        projects::change_status(second.id, &[ProjectStatus::Ready], ProjectStatus::Deleted).await?;
        walk.go(
            &format!("DELETE {route}"),
            &place,
            on.me(),
            password.clone(),
            "project.removed",
        )
        .await?;
    }

    Ok(())
}

async fn walk_backups(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let _workflows = workflow::fake();
    let backup = create!(ProjectBackup {
        project_id: on.shop.project.id,
        why: BackupReason::Daily,
        object: uuid7(),
        key: "none",
        size: 1,
        database_size: 1,
        schema_version: 1,
        details: Json(BackupDetails::default()),
        taken_at: Timestamp::now(),
    })
    .await?;
    let form = json!({ "backup": backup.id });
    let done = async || {
        ProjectRestore::query()
            .update()
            .status(RestoreStatus::Failed)
            .finished_at(Timestamp::now())
            .await
            .map(drop)
    };
    let route = within("POST", "/restores");
    walk.go(&route, &on.place(), on.me(), form.clone(), "backup.restore_started")
        .await?;
    done().await?;
    let [_, reference] = on.place();
    walk.go(
        &remote("POST", "/restores"),
        &[reference],
        on.terminal(),
        form,
        "backup.restore_started",
    )
    .await?;

    done().await
}

async fn walk_keys_and_secrets(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let place = on.place();
    let [slug, reference] = on.place();
    let new_key = json!({ "name": "New", "kind": "secret", "scopes": ["data:read"] });
    let route = within("POST", "/keys");
    walk.go(&route, &place, on.me(), new_key.clone(), "key.created").await?;
    let made = walk
        .go(
            &remote("POST", "/keys"),
            &[reference],
            on.terminal(),
            new_key,
            "key.created",
        )
        .await?
        .json();
    walk.hidden.push(made["key"].as_str().unwrap().to_owned());
    let id = db::query!("SELECT min(id)::text FROM api_keys WHERE name = 'New'")
        .scalar::<String>()
        .await?
        .unwrap();
    let route = within("DELETE", "/keys/{api_key}");
    walk.go(&route, &[slug, reference, &id], on.me(), Value::Null, "key.revoked")
        .await?;
    let route = remote("DELETE", "/keys/{api_key}");
    let place_of_key = [reference, &made["id"].to_string()];
    walk.go(&route, &place_of_key, on.terminal(), Value::Null, "key.revoked")
        .await?;

    let form = json!({ "name": "STRIPE_KEY", "value": SECRET, "host": "api.stripe.com" });
    walk.go(&within("POST", "/secrets"), &place, on.me(), form, "secret.saved")
        .await?;
    let route = within("DELETE", "/secrets/{name}");
    let place_of_secret = [slug, reference, "STRIPE_KEY"];
    walk.go(&route, &place_of_secret, on.me(), Value::Null, "secret.removed")
        .await?;
    let form = json!({ "value": SECRET, "webhook": true });
    let route = remote("PUT", "/secrets/{name}");
    walk.go(
        &route,
        &[reference, "HOOK"],
        on.terminal(),
        form.clone(),
        "secret.saved",
    )
    .await?;
    let route = remote("DELETE", "/secrets/{name}");
    walk.go(
        &route,
        &[reference, "HOOK"],
        on.terminal(),
        Value::Null,
        "secret.removed",
    )
    .await?;
    let route = remote("PUT", "/secrets/{name}");
    walk.go(&route, &[reference, "HOOK"], on.terminal(), form, "secret.saved")
        .await?;
    let form = json!({ "at_once": true });
    let made = walk
        .go(
            &remote("POST", "/job-secret"),
            &[reference],
            on.terminal(),
            form.clone(),
            "job_secret.replaced",
        )
        .await?
        .json();
    walk.hidden.push(made["secret"].as_str().unwrap().to_owned());
    let route = within("POST", "/jobs/settings");
    walk.go(&route, &place, on.me(), form.clone(), "job_secret.replaced")
        .await?;
    let route = within("POST", "/users/sign-in/key");
    walk.go(&route, &place, on.me(), form, "signing_key.replaced").await?;
    let form = json!({ "cents": 500 });
    let route = within("PUT", "/monthly-limit");
    walk.go(&route, &place, on.me(), form, "limit.changed").await?;

    Ok(())
}

async fn walk_database(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let place = on.place();
    let [slug, reference] = on.place();
    walk.go(
        &within("POST", "/sql"),
        &place,
        on.me(),
        json!({ "sql": SQL }),
        "sql.ran",
    )
    .await?;
    let form = json!({ "sql": SQL, "write": true });
    walk.go("POST /api/v1/sql", &[], on.robot(), form, "sql.ran").await?;
    let create = "CREATE TABLE menus (id int); INSERT INTO menus VALUES (1)";
    let files =
        |second: &str| json!({ "plan": false, "files": { "migrations": { "1.sql": create, "2.sql": second } } });
    let route = "POST /api/v1/deploys";
    walk.go(route, &[], on.robot(), files("SELECT 1"), "deploy.applied")
        .await?;
    for decision in ["reject", "approve"] {
        let drop = json!({ "plan": false, "files": { "migrations": {
            "1.sql": create, "2.sql": "SELECT 1", "3.sql": "DROP TABLE menus",
        } } });
        walk.go(route, &[], on.robot(), drop, "deploy.requested").await?;
        let deploy = Deploy::query().order_by(Deploy::id.desc()).first_or_fail().await?.id;
        let route = within("POST", &format!("/deploys/{{deploy}}/{decision}"));
        let action = if decision == "reject" {
            "deploy.rejected"
        } else {
            "deploy.approved"
        };
        walk.go(
            &route,
            &[slug, reference, &deploy.to_string()],
            on.me(),
            Value::Null,
            action,
        )
        .await?;
    }

    Ok(())
}

async fn walk_users_and_files(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let place = on.place();
    let [slug, reference] = on.place();
    let project = &on.shop.project;
    let form = json!({ "email": "guest@example.com" });
    walk.go(&within("POST", "/users"), &place, on.me(), form, "user.added")
        .await?;
    let guest = on.shop.text("SELECT id::text FROM auth.users").await?;
    let place_of_user = [slug, reference, guest.as_str()];
    let form = json!({ "blocked": true });
    walk.go(
        &within("PUT", "/users/{end_user}"),
        &place_of_user,
        on.me(),
        form,
        "user.changed",
    )
    .await?;
    let route = within("DELETE", "/users/{end_user}");
    walk.go(&route, &place_of_user, on.me(), Value::Null, "user.deleted")
        .await?;
    Project::query()
        .filter(Project::id.eq(project.id))
        .update()
        .buckets(serde_json::from_value::<app::services::bucket_settings::Buckets>(
            json!({ "photos": {} }),
        )?)
        .job_settings(serde_json::from_value::<Jobs>(json!({ "pay": {} }))?)
        .await?;
    on.shop
        .sql(
            "INSERT INTO storage.files (id, version, bucket, path, size, type)
         VALUES (gen_random_uuid(), gen_random_uuid(), 'photos', 'a.png', 1, 'image/png')",
        )
        .await?;
    let route = within("DELETE", "/files");
    let place_of_file = [slug, reference, "?bucket=photos&path=a.png"];
    walk.go(&route, &place_of_file, on.me(), Value::Null, "file.deleted")
        .await?;

    Ok(())
}

async fn walk_jobs(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let [slug, reference] = on.place();
    let project = &on.shop.project;
    let next = Timestamp::from(laravel::now() + 1.minute());
    db::query!(
        "INSERT INTO project_schedules (project_id, name, cron, timezone, starts, input, next_at)
         VALUES ({project.id}, 'daily', '0 8 * * *', 'Europe/Berlin', 'pay', '{{}}', {next})"
    )
    .insert()
    .await?;
    let settings = json!({ "verify": "stripe", "secret": "HOOK", "starts": "pay" }).to_string();
    db::query!("INSERT INTO project_webhooks (project_id, name, settings) VALUES ({project.id}, 'stripe', {settings})")
        .insert()
        .await?;
    for (with, step, action) in [
        ("browser", "pause", "schedule.paused"),
        ("key", "resume", "schedule.resumed"),
        ("key", "pause", "schedule.paused"),
        ("browser", "resume", "schedule.resumed"),
    ] {
        if with == "key" {
            let route = format!("POST /api/v1/schedules/{{schedule}}/{step}");
            walk.go(&route, &["daily"], on.robot(), Value::Null, action).await?;
        } else {
            let route = within("POST", &format!("/jobs/schedules/{{schedule}}/{step}"));
            walk.go(&route, &[slug, reference, "daily"], on.me(), json!({}), action)
                .await?;
        }
    }
    let route = within("POST", "/jobs/webhooks/{webhook}/test");
    walk.go(
        &route,
        &[slug, reference, "stripe"],
        on.me(),
        json!({}),
        "webhook.tested",
    )
    .await?;
    let new = NewJob {
        name: "pay",
        input: &json!({}),
        caller: &Caller::Service,
        source: Source::Key("Robot"),
        run_at: None,
        priority: 0,
        once: None,
    };
    let job = project_jobs::enqueue(project.id, &new).await?.0;
    let route = within("POST", "/jobs/{job}/cancel");
    walk.go(&route, &[slug, reference, &job], on.me(), Value::Null, "job.cancelled")
        .await?;
    db::query!("UPDATE project_jobs SET status = 'dead' WHERE id = {job}")
        .update()
        .await?;
    let route = within("POST", "/jobs/{job}/retry");
    walk.go(&route, &[slug, reference, &job], on.me(), Value::Null, "job.retried")
        .await?;

    Ok(())
}

async fn walk_agents(walk: &mut Walk<'_>, on: &Stage<'_>) -> laravel::Result<()> {
    let [slug, reference] = on.place();
    let project = &on.shop.project;
    let first = deploy(project, 0).await?.to_string();
    deploy(project, 1).await?;
    let route = within("POST", "/agent-versions/{agent_version}/activate");
    walk.go(
        &route,
        &[slug, reference, &first],
        on.me(),
        Value::Null,
        "agents.activated",
    )
    .await?;
    let form = json!({ "version": 2 });
    walk.go(
        "POST /api/v1/agents/rollback",
        &[],
        on.robot(),
        form,
        "agents.activated",
    )
    .await?;
    assert_eq!(AgentVersion::query().count().await?, 2);
    let failed = started(on.app, &on.key, "proof", json!({ "mode": "mistake" })).await;
    let route = within("POST", "/runs/{run}/retry");
    walk.go(&route, &[slug, reference, &failed], on.me(), Value::Null, "run.retried")
        .await?;
    let mut waiting = Vec::new();
    for _ in 0..3 {
        waiting.push(started(on.app, &on.key, "proof", json!({ "mode": "approval" })).await);
    }
    wait_an_hour(on.app).await;
    let route = within("POST", "/runs/{run}/cancel");
    walk.go(
        &route,
        &[slug, reference, &waiting[0]],
        on.me(),
        Value::Null,
        "run.cancelled",
    )
    .await?;
    let form = json!({ "name": "publish", "approved": true });
    let route = within("POST", "/runs/{run}/decision");
    walk.go(&route, &[slug, reference, &waiting[1]], on.me(), form, "run.decided")
        .await?;
    let form = json!({ "approved": true });
    let route = "POST /api/v1/runs/{run}/approvals/{name}";
    walk.go(route, &[&waiting[2], "publish"], on.robot(), form, "run.decided")
        .await?;

    Ok(())
}

async fn count(action: &str) -> laravel::Result<i64> {
    Ok(db::query!("SELECT count(*) FROM activity WHERE action = {action}")
        .scalar::<i64>()
        .await?
        .unwrap())
}

#[laravel::test]
async fn what_an_app_does_all_day_does_not_fill_the_log(app: Application) -> laravel::Result<()> {
    let mut server = Server::new().await?;
    let shop = Shop::new(&app, &mut server, "Shop").await?;
    let before = db::query!("SELECT count(*) FROM activity").scalar::<i64>().await?;

    let row = json!({ "body": "Hello", "owner": null });
    shop.ask("post", "/data/notes", &shop.secret, None, row)
        .await
        .assert_created();
    let user = json!({ "email": "guest@example.com" });
    shop.manage("post", "", user).await.assert_created();
    let read = json!({ "sql": "SELECT * FROM notes" });
    shop.ask("post", "/sql", &shop.secret, None, read).await.assert_ok();
    let plan = json!({ "plan": true, "files": { "migrations": { "1.sql": "CREATE TABLE menus (id int)" } } });
    shop.ask("post", "/deploys", &shop.secret, None, plan).await.assert_ok();
    assert_eq!(
        db::query!("SELECT count(*) FROM activity").scalar::<i64>().await?,
        before
    );

    // A server that writes with SQL all day gets an entry now and then...
    let write = async || {
        let sql = json!({ "sql": SQL, "write": true });
        shop.ask("post", "/sql", &shop.secret, None, sql).await.assert_ok();
    };
    write().await;
    write().await;
    assert_eq!(count("sql.ran").await?, 1);
    app.travel(11.minutes());
    write().await;
    assert_eq!(count("sql.ran").await?, 2);

    // A deploy without anything new isn't one, and a failed one leaves nothing...
    let deploy = async |sql: &str| {
        let files = json!({ "plan": false, "files": { "migrations": { "1.sql": sql } } });
        shop.ask("post", "/deploys", &shop.secret, None, files).await
    };
    deploy("CREATE TABLE menus (").await.assert_status(400);
    assert_eq!(count("deploy.applied").await?, 0);
    deploy("CREATE TABLE menus (id int)").await.assert_ok();
    deploy("CREATE TABLE menus (id int)").await.assert_ok();
    assert_eq!(count("deploy.applied").await?, 1);

    server.remove().await
}

#[laravel::test]
async fn an_entry_and_its_change_are_saved_together(app: Application) -> laravel::Result<()> {
    let (owner, project) = ready_project("Shop").await?;
    let team = Team::find_or_fail(project.team_id).await?;
    // The log can't be written...
    db::query!("ALTER TABLE activity ADD CONSTRAINT is_full CHECK (action <> 'team.renamed') NOT VALID")
        .unprepared()
        .await?;

    app.put(format!("/teams/{}", team.slug))
        .json(json!({ "name": "New" }))
        .acting_as(&owner)
        .await
        .assert_status(500);
    assert_eq!(team.fresh().await?.unwrap().name, "Shop");

    Ok(())
}

#[laravel::test]
async fn nobody_changes_or_removes_an_entry(_app: Application) -> laravel::Result<()> {
    ready_project("Shop").await?;
    let before = count("project.created").await?;
    assert_eq!(before, 1);

    // Each in a savepoint, because the test itself runs in a transaction...
    for sql in [
        "UPDATE activity SET summary = 'Nothing'",
        "DELETE FROM activity",
        "TRUNCATE activity",
    ] {
        let refused = db::transaction(async |tx| tx.query(sql).unprepared().await).await;
        let message = refused.unwrap_err().to_string();
        assert!(message.contains("can't be changed or removed"), "{sql}: {message}");
    }
    assert_eq!(count("project.created").await?, before);

    // What's too old goes, and only that...
    let old = Timestamp::from(laravel::now() - (366 * 24).hours());
    db::query!(
        "INSERT INTO activity (action, summary, actor_kind, actor_name, created_at)
         VALUES ('old', 'Long ago', 'stacship', 'StacShip', {old})"
    )
    .insert()
    .await?;
    assert_eq!(audit::prune().await?, 1);
    assert_eq!((count("old").await?, count("project.created").await?), (0, before));

    Ok(())
}

#[laravel::test]
async fn only_owners_and_admins_read_their_own_teams_activity(app: Application) -> laravel::Result<()> {
    let (owner, shop) = ready_project("Shop").await?;
    let (stranger, other) = ready_project("Other").await?;
    let (team, theirs) = (
        Team::find_or_fail(shop.team_id).await?,
        Team::find_or_fail(other.team_id).await?,
    );
    let viewer = User::factory().create().await?;
    create!(Membership {
        team: &team,
        user: &viewer,
        role: Role::Viewer
    })
    .await?;
    for name in ["Second name", "Third name"] {
        projects::rename(&shop, name).await?;
    }
    let (_, key) = api_keys::create(&shop, "Robot", KeyKind::Secret, &[Scope::Deploy, Scope::DataRead], None).await?;

    let page = format!("/teams/{}/activity", team.slug);
    app.get(&page).await.assert_redirect_to("/login");
    app.get(&page).acting_as(&viewer).await.assert_forbidden();
    app.get(&page).acting_as(&stranger).await.assert_not_found();
    let shown = app.get(&page).acting_as(&owner).await;
    shown.assert_ok().assert_inertia().component("Teams/Activity");
    assert!(shown.text().contains("Third name") && !shown.text().contains(&other.reference));
    // The reference of another team's project finds nothing of it...
    let query = format!("{page}?project={}", other.reference);
    let shown = app.get(&query).acting_as(&owner).await;
    shown.assert_inertia().has_count("entries", 0);

    // The same with the command line, and never with a key...
    let of_project = |project: &Project| format!("/projects/{}/activity", project.reference);
    let of_team = |team: &Team| format!("/teams/{}/activity", team.slug);
    let read = async |path: &str, token: &str| {
        let response = app.get(format!("/api/v1{path}")).token(token).await;
        let start = path.split('/').nth(1).unwrap();
        let described = if start == "teams" {
            "/teams/{team}/activity"
        } else {
            "/projects/{project}/activity"
        };
        openapi::check(&response, "get", described);
        response
    };
    let (mine, viewers, strangers) = (login(&owner).await?, login(&viewer).await?, login(&stranger).await?);
    for path in [of_project(&shop), of_team(&team)] {
        read(&path, &mine).await.assert_ok();
        assert_eq!(openapi::error(&read(&path, &viewers).await).0, "permission_denied");
        assert_eq!(openapi::error(&read(&path, &strangers).await).0, "not_found");
        assert_eq!(openapi::error(&read(&path, &key).await).0, "key_invalid");
    }
    for path in [of_project(&other), of_team(&theirs)] {
        assert_eq!(openapi::error(&read(&path, &mine).await).0, "not_found");
    }
    let everything = read(&of_team(&team), &mine).await;
    assert!(!everything.text().contains(&other.reference));

    // Page by page, without a gap or an entry twice...
    let summaries = |answer: &Value| -> Vec<String> {
        let entries = answer["entries"].as_array().unwrap();
        entries
            .iter()
            .map(|entry| entry["summary"].as_str().unwrap().to_owned())
            .collect()
    };
    let path = of_project(&shop);
    let all = summaries(&read(&path, &mine).await.json());
    let mut pages = Vec::new();
    let mut next = format!("{path}?limit=2");
    loop {
        let answer = read(&next, &mine).await.json();
        pages.extend(summaries(&answer));
        if answer["has_more"] == false {
            break;
        }
        next = format!("{path}?limit=2&before={}", answer["entries"][1]["id"]);
    }
    assert_eq!(pages, all);
    assert!(all.iter().any(|summary| summary.contains("Third name")));
    for query in ["?limit=0", "?limit=101", "?before=x", "?color=red"] {
        let refused = read(&format!("{path}{query}"), &mine).await;
        assert_eq!(openapi::error(&refused).0, "invalid_query", "{query}");
    }

    Ok(())
}

#[laravel::test]
async fn a_teams_activity_outlives_its_projects_and_people(app: Application) -> laravel::Result<()> {
    let (owner, project) = ready_project("Shop").await?;
    let team = Team::find_or_fail(project.team_id).await?;
    let admin = create!(User::factory() { name: "Bo", email: "bo@example.com" }).await?;
    create!(Membership {
        team: &team,
        user: &admin,
        role: Role::Admin
    })
    .await?;
    app.put(format!("/teams/{}/projects/{}", team.slug, project.reference))
        .json(json!({ "name": "Renamed by Bo" }))
        .acting_as(&admin)
        .await;
    app.delete("/account")
        .json(json!({ "current_password": PASSWORD }))
        .acting_as(&admin)
        .await
        .assert_redirect_to("/");
    project.clone().delete().await?;

    let query = format!("/teams/{}/activity?project={}", team.slug, project.reference);
    let page = app.get(&query).acting_as(&owner).await;
    page.assert_inertia()
        .equals("entries.0.actor.email", "bo@example.com")
        .equals("entries.0.project.name", "Renamed by Bo");
    let page = app
        .get(format!("/teams/{}/activity", team.slug))
        .acting_as(&owner)
        .await;
    page.assert_inertia().equals("entries.0.action", "member.left");

    Ok(())
}

/// Behind our own proxy.
fn behind_a_proxy() -> Application {
    app::testing::configure()
        .with_env("TRUSTED_PROXIES", "127.0.0.1")
        .create()
}

async fn address_of_a_rename(app: &Application) -> laravel::Result<Option<String>> {
    let owner = User::factory().create().await?;
    let team = teams::create(&owner, "Shop").await?;
    app.put(format!("/teams/{}", team.slug))
        .header("x-forwarded-for", "203.0.113.7")
        .json(json!({ "name": "New" }))
        .acting_as(&owner)
        .await
        .assert_redirect();

    db::query!("SELECT ip FROM activity WHERE action = 'team.renamed'")
        .scalar::<String>()
        .await
}

#[laravel::test]
async fn a_visitor_cannot_make_up_their_address(app: Application) -> laravel::Result<()> {
    assert_eq!(address_of_a_rename(&app).await?.as_deref(), Some("127.0.0.1"));

    Ok(())
}

#[laravel::test(app = behind_a_proxy)]
async fn our_own_proxy_says_who_the_visitor_is(app: Application) -> laravel::Result<()> {
    assert_eq!(address_of_a_rename(&app).await?.as_deref(), Some("203.0.113.7"));

    Ok(())
}
