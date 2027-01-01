use laravel::auth::Authenticate;
use laravel::http::middleware::{LimitBody, Throttle};
use laravel::prelude::*;
use serde_json::json;

use crate::http::guards::{ApiKeys, ApiKeysAlone};
use crate::http::handlers::api::{
    activity, agents, auth, backups, data, deploys, job_secrets, jobs, keys, live, login, openapi, project, projects,
    providers, restores, runs, schedules, secrets, sql, storage, tables, usage, users, webhooks,
};
use crate::http::middleware::{refuse_users, remember_login, require_scope};
use crate::models::Scope;

pub fn routes(route: &mut Router) {
    route.get("/version", async || Json(json!({ "laravel": laravel::VERSION })));

    route.get("/v1/openapi.json", openapi::show);
    route
        .post("/v1/login", login::store)
        .middleware(Throttle::per_minute(10).bucket("cli-login"));
    route
        .post("/v1/login/finish", login::finish)
        .middleware(Throttle::per_minute(60).bucket("cli-finish"));

    // For `stacship login`, whose token stands for a person...
    route
        .prefix("/v1")
        .middleware(Authenticate)
        .middleware(remember_login)
        .scope_bindings()
        .group(|route| {
            route.delete("/login", login::destroy);
            route.get("/projects", projects::index);
            route
                .post("/projects", projects::store)
                .middleware(Throttle::per_minute(10).bucket("projects"));
            route.get("/projects/{project}", projects::show);
            route.get("/projects/{project}/keys", keys::index);
            route
                .post("/projects/{project}/keys", keys::store)
                .middleware(Throttle::per_minute(20).bucket("api-keys"));
            route.delete("/projects/{project}/keys/{api_key}", keys::destroy);
            route.get("/projects/{project}/secrets", secrets::index);
            route
                .put("/projects/{project}/secrets/{name}", secrets::update)
                .middleware(Throttle::per_minute(60).bucket("secrets"));
            route.delete("/projects/{project}/secrets/{name}", secrets::destroy);
            route
                .post("/projects/{project}/job-secret", job_secrets::store)
                .middleware(Throttle::per_minute(10).bucket("job-secrets"));
            route.get("/projects/{project}/usage", usage::show);
            route.get("/projects/{project}/backups", backups::index);
            route
                .post("/projects/{project}/restores", restores::store)
                .middleware(Throttle::per_minute(10).bucket("restores"));
            route.get("/projects/{project}/activity", activity::of_project);
            route.get("/teams/{team}/activity", activity::of_team);
        });

    route
        .get("/v1/auth/{project}/.well-known/jwks.json", auth::keys)
        .middleware(Throttle::per_minute(300).bucket("public-keys"));

    // Files of public buckets, for browsers without a key...
    route
        .get("/v1/public/{project}/{bucket}/{*path}", storage::show_public)
        .middleware(Throttle::per_minute(1200).bucket("public-files"));

    // Google and Apple send browsers here, without a key...
    route
        .prefix("/v1/auth/callback")
        .middleware(LimitBody::bytes(16 * 1024))
        .middleware(Throttle::per_minute(120).bucket("sign-in-callback"))
        .group(|route| {
            route.get("/{provider}", providers::come_back);
            route.post("/{provider}", providers::come_back);
        });

    // Signing in is limited in `services/sign_in_limits.rs`, by address and by person...
    route
        .prefix("/v1/auth")
        .middleware(Authenticate::via::<ApiKeysAlone>())
        .middleware(LimitBody::bytes(16 * 1024))
        .group(|route| {
            route.post("/sign-up", auth::sign_up);
            route.post("/verify", auth::verify);
            route.post("/sign-in", auth::sign_in);
            route.post("/sign-in/token", providers::sign_in_with_token);
            route.post("/sign-in/web", providers::start);
            route.post("/sign-in/code", providers::sign_in_with_code);
            route.post("/refresh", auth::refresh);
            route.post("/sign-out", auth::sign_out);
            route.post("/forgot-password", auth::forgot_password);
            route.post("/reset-password", auth::reset_password);
        });
    route
        .prefix("/v1/auth/user")
        .middleware(Authenticate::via::<ApiKeys>())
        .middleware(LimitBody::bytes(16 * 1024))
        .group(|route| {
            route.get("/", auth::show);
            route.delete("/", auth::destroy);
            route.post("/password", auth::change_password);
            route.post("/email", auth::change_email);
            route.post("/email/confirm", auth::confirm_email);
            route.post("/providers", providers::store);
            route.delete("/providers/{provider}", providers::destroy);
        });

    route
        .prefix("/v1")
        .middleware(Authenticate::via::<ApiKeys>())
        .group(|route| {
            route.get("/project", project::show);
            route
                .get("/data/{table}", data::index)
                .middleware(require_scope(Scope::DataRead));
            route
                .post("/data/{table}", data::store)
                .middleware(require_scope(Scope::DataWrite));
            // These pick rows with a filter, which tells the caller what is in them...
            route
                .patch("/data/{table}", data::update)
                .middleware(require_scope(Scope::DataWrite))
                .middleware(require_scope(Scope::DataRead));
            route
                .delete("/data/{table}", data::destroy)
                .middleware(require_scope(Scope::DataWrite))
                .middleware(require_scope(Scope::DataRead));
        });

    // What each of the things to watch needs is checked in the handler...
    route
        .post("/v1/live", live::store)
        .middleware(Authenticate::via::<ApiKeys>())
        .middleware(LimitBody::bytes(64 * 1024))
        .middleware(Throttle::per_minute(1200).bucket("live"));

    // Files, whose content goes straight to the storage and never through here...
    route
        .prefix("/v1")
        .middleware(Authenticate::via::<ApiKeys>())
        .middleware(LimitBody::bytes(16 * 1024))
        .group(|route| {
            route
                .get("/storage/{bucket}", storage::index)
                .middleware(require_scope(Scope::StorageRead));
            route
                .post("/storage/{bucket}", storage::store)
                .middleware(require_scope(Scope::StorageWrite))
                .middleware(Throttle::per_minute(1200).bucket("uploads"));
            route
                .get("/storage/{bucket}/{*path}", storage::show)
                .middleware(require_scope(Scope::StorageRead));
            route
                .delete("/storage/{bucket}/{*path}", storage::destroy)
                .middleware(require_scope(Scope::StorageWrite))
                .middleware(require_scope(Scope::StorageRead));
            route
                .post("/uploads/{upload}", storage::finish)
                .middleware(require_scope(Scope::StorageWrite));
        });

    // Agents that apps start, and their results...
    route
        .prefix("/v1")
        .middleware(Authenticate::via::<ApiKeys>())
        .middleware(require_scope(Scope::RunAgents))
        .group(|route| {
            route
                .post("/agents/{agent}/runs", runs::store)
                .middleware(LimitBody::megabytes(2))
                .middleware(Throttle::per_minute(120).bucket("runs"));
            route.get("/runs", runs::index);
            route.get("/runs/{run}", runs::show);
            route.post("/runs/{run}/cancel", runs::cancel);
        });

    // What a user's token doesn't open...
    route
        .prefix("/v1")
        .middleware(Authenticate::via::<ApiKeys>())
        .middleware(refuse_users)
        .group(|route| {
            route
                .prefix("/auth/users")
                .middleware(require_scope(Scope::ManageUsers))
                .middleware(Throttle::per_minute(300).bucket("users"))
                .group(|route| {
                    route.get("/", users::index);
                    route.post("/", users::store);
                    route.get("/{user}", users::show);
                    route.patch("/{user}", users::update);
                    route.delete("/{user}", users::destroy);
                });
            route
                .get("/auth/settings", auth::settings)
                .middleware(require_scope(Scope::ManageUsers))
                .middleware(Throttle::per_minute(300).bucket("users"));
            route
                .get("/storage", storage::buckets)
                .middleware(require_scope(Scope::StorageRead));
            route
                .post("/sql", sql::run)
                .middleware(require_scope(Scope::DataRead))
                .middleware(Throttle::per_minute(120).bucket("sql"));
            route
                .get("/tables", tables::index)
                .middleware(require_scope(Scope::Deploy))
                .middleware(Throttle::per_minute(60).bucket("tables"));
            route
                .post("/deploys", deploys::store)
                .middleware(require_scope(Scope::Deploy))
                .middleware(LimitBody::megabytes(10))
                .middleware(Throttle::per_minute(30).bucket("deploys"));
            route
                .prefix("/runs")
                .middleware(require_scope(Scope::RunAgents))
                .group(|route| {
                    route
                        .get("/{run}/events", runs::events)
                        .middleware(Throttle::per_minute(120).bucket("run-events"));
                    route
                        .post("/{run}/retry", runs::retry)
                        .middleware(Throttle::per_minute(120).bucket("runs"));
                });
            route
                .post("/runs/{run}/approvals/{name}", runs::decide)
                .middleware(require_scope(Scope::ApproveAgents));
            route
                .prefix("/jobs")
                .middleware(LimitBody::bytes(512 * 1024))
                .middleware(Throttle::per_minute(3000).bucket("jobs"))
                .group(|route| {
                    route.get("/", jobs::index).middleware(require_scope(Scope::ReadJobs));
                    route.post("/", jobs::store).middleware(require_scope(Scope::QueueJobs));
                    route
                        .post("/claim", jobs::claim)
                        .middleware(require_scope(Scope::DoJobs));
                    route
                        .get("/{job}", jobs::show)
                        .middleware(require_scope(Scope::ReadJobs));
                    route
                        .post("/{job}/cancel", jobs::cancel)
                        .middleware(require_scope(Scope::QueueJobs));
                    route
                        .post("/{job}/retry", jobs::retry)
                        .middleware(require_scope(Scope::QueueJobs));
                    route
                        .post("/{job}/heartbeat", jobs::heartbeat)
                        .middleware(require_scope(Scope::DoJobs));
                    route
                        .post("/{job}/complete", jobs::complete)
                        .middleware(require_scope(Scope::DoJobs));
                });
            route
                .prefix("/schedules")
                .middleware(Throttle::per_minute(300).bucket("schedules"))
                .group(|route| {
                    route
                        .get("/", schedules::index)
                        .middleware(require_scope(Scope::ReadJobs));
                    route
                        .post("/{schedule}/pause", schedules::pause)
                        .middleware(require_scope(Scope::QueueJobs));
                    route
                        .post("/{schedule}/resume", schedules::resume)
                        .middleware(require_scope(Scope::QueueJobs));
                });
            route
                .get("/webhooks", webhooks::index)
                .middleware(require_scope(Scope::ReadJobs))
                .middleware(Throttle::per_minute(300).bucket("webhooks-list"));
            route
                .post("/webhooks/{webhook}/test", webhooks::test)
                .middleware(require_scope(Scope::QueueJobs))
                .middleware(LimitBody::megabytes(1))
                .middleware(Throttle::per_minute(60).bucket("webhooks-test"));
            route
                .prefix("/agents")
                .middleware(require_scope(Scope::Deploy))
                .group(|route| {
                    route.get("/", agents::index);
                    route.get("/files/{sha256}", agents::show_file);
                    route
                        .put("/files/{sha256}", agents::store_file)
                        .middleware(LimitBody::megabytes(10))
                        .middleware(Throttle::per_minute(30).bucket("agent-files"));
                    route
                        .post("/rollback", agents::roll_back)
                        .middleware(Throttle::per_minute(30).bucket("deploys"));
                });
        });
}
