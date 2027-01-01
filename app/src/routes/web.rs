use laravel::auth::{Authenticate, RedirectIfAuthenticated, RequireVerifiedEmail};
use laravel::http::middleware::{Throttle, ValidateSignature};
use laravel::prelude::*;

use crate::edition;
use crate::http::handlers::{
    account, account_email, account_notices, account_password, activity, agents, api_keys, auth, backups, command_line,
    command_menu, dashboard, deleted_projects, end_users, files, invitations, job_settings, jobs, link_accounts,
    members, migrations, passwords, projects, restores, runs, schedules, second_factor, secrets, sign_in_settings, sql,
    tables, team_invitations, team_usage, teams, two_factor_challenge, usage, verification, webhook_settings,
};
use crate::http::middleware::limit_dashboard;

pub fn routes(route: &mut Router) {
    edition::web(route);

    route.middleware(limit_dashboard).group(dashboard_routes);

    route.fallback(async || laravel::abort(404));
}

fn dashboard_routes(route: &mut Router) {
    route.middleware(ValidateSignature).group(|route| {
        route.get("/join/{invitation}", link_accounts::show_for_team);
        route
            .post("/join/{invitation}", link_accounts::store_for_team)
            .middleware(Throttle::per_minute(10).bucket("register"));
    });

    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", auth::show_login);
        route.post("/login", auth::login);
        route.get("/register", auth::show_register);
        route
            .post("/register", auth::register)
            .middleware(Throttle::per_minute(10).bucket("register"));
        route.get("/forgot-password", passwords::show_forgot_password);
        route
            .post("/forgot-password", passwords::send_reset_link)
            .middleware(Throttle::per_minute(10).bucket("forgot-password"));
        route.get("/reset-password/{token}", passwords::show_reset_password);
        route.post("/reset-password", passwords::reset_password);
        // The framework limits how often someone can try...
        route.get("/two-factor-challenge", two_factor_challenge::show);
        route.post("/two-factor-challenge", two_factor_challenge::store);
        route.middleware(ValidateSignature).group(|route| {
            route.get("/welcome/{email}", link_accounts::show);
            route
                .post("/welcome/{email}", link_accounts::store)
                .middleware(Throttle::per_minute(10).bucket("register"));
        });
    });

    route.middleware(Authenticate).group(|route| {
        route.post("/logout", auth::logout);
        route.get("/dashboard", dashboard::show);

        route.get("/verify-email", verification::show);
        route
            .post("/verify-email", verification::store)
            .middleware(Throttle::per_minute(6).bucket("verification-email"));
        route
            .get("/verify-email/{id}/{hash}", verification::update)
            .middleware(Throttle::per_minute(6).bucket("verification-link"));

        route.prefix("/account").group(|route| {
            route.get("/", account::show);
            route.put("/", account::update);
            route.put("/notices", account_notices::update);
            route
                .get("/email/{from}/{email}", account_email::confirm)
                .middleware(ValidateSignature);
            route.get("/second-factor", second_factor::show);
            // These ask for the password, so nobody gets to try many...
            route
                .middleware(Throttle::per_minute(10).bucket("account"))
                .group(|route| {
                    route.delete("/", account::destroy);
                    route.put("/email", account_email::update);
                    route.put("/password", account_password::update);
                    // Otherwise someone could sign up with another's address and lock them out for good...
                    route
                        .post("/second-factor", second_factor::store)
                        .middleware(RequireVerifiedEmail);
                    route.put("/second-factor", second_factor::update);
                    route.patch("/second-factor", second_factor::replace_codes);
                    route.delete("/second-factor", second_factor::destroy);
                });
        });

        // Codes are short, so nobody gets to try many...
        route.middleware(Throttle::per_minute(30).bucket("cli")).group(|route| {
            route.get("/cli", command_line::show);
            route.post("/cli", command_line::decide);
        });
        route.delete("/cli/{id}", command_line::destroy);

        route.middleware(ValidateSignature).group(|route| {
            route.get("/invitations/{invitation}", invitations::show);
            route.post("/invitations/{invitation}", invitations::accept);
        });

        route.get("/teams/create", teams::create);
        route.post("/teams", teams::store);

        route.prefix("/teams/{team}").scope_bindings().group(|route| {
            route.get("/settings", teams::edit);
            route.put("/", teams::update);
            route.delete("/", teams::destroy);

            route.get("/menu", command_menu::team);
            route.get("/projects/{project}/menu", command_menu::project);

            route.get("/members", members::index);
            route.put("/members/{membership}", members::update);
            route.delete("/members/{membership}", members::destroy);

            route
                .post("/invitations", team_invitations::store)
                .middleware(RequireVerifiedEmail)
                .middleware(Throttle::per_minute(20).bucket("invitations"));
            route.delete("/invitations/{invitation}", team_invitations::destroy);

            route.get("/projects", projects::index);
            route.get("/activity", activity::index);
            route.get("/usage", team_usage::show);
            route
                .get("/projects/create", projects::create)
                .middleware(RequireVerifiedEmail);
            route
                .post("/projects", projects::store)
                .middleware(RequireVerifiedEmail)
                .middleware(Throttle::per_minute(10).bucket("projects"));
            route.get("/projects/{project}", projects::show);
            route.get("/projects/{project}/usage", usage::show);
            route.put("/projects/{project}", projects::update);
            route
                .delete("/projects/{project}", projects::destroy)
                .middleware(Throttle::per_minute(10).bucket("account"));
            route.put("/projects/{project}/deletion", deleted_projects::update);
            route
                .delete("/projects/{project}/deletion", deleted_projects::destroy)
                .middleware(Throttle::per_minute(10).bucket("account"));
            route
                .post("/projects/{project}/provision", projects::provision)
                .middleware(Throttle::per_minute(10).bucket("projects"));

            route.get("/projects/{project}/keys", api_keys::index);
            route
                .post("/projects/{project}/keys", api_keys::store)
                .middleware(Throttle::per_minute(20).bucket("api-keys"));
            route.delete("/projects/{project}/keys/{api_key}", api_keys::destroy);

            route.get("/projects/{project}/backups", backups::index);
            route
                .post("/projects/{project}/restores", restores::store)
                .middleware(Throttle::per_minute(10).bucket("restores"));

            route.get("/projects/{project}/tables", tables::index);
            route.get("/projects/{project}/sql", sql::show);
            route
                .post("/projects/{project}/sql", sql::run)
                .middleware(Throttle::per_minute(60).bucket("sql"));
            route.get("/projects/{project}/agents", agents::index);
            route.put("/projects/{project}/monthly-limit", agents::limit);
            route.post(
                "/projects/{project}/agent-versions/{agent_version}/activate",
                agents::activate,
            );
            route.prefix("/projects/{project}/runs").group(|route| {
                route.get("/", runs::index);
                route.get("/{run}", runs::show);
                route
                    .get("/{run}/events", runs::events)
                    .middleware(Throttle::per_minute(120).bucket("run-events"));
                route.post("/{run}/cancel", runs::cancel);
                route.post("/{run}/retry", runs::retry);
                route.post("/{run}/decision", runs::decide);
            });
            route.prefix("/projects/{project}/jobs").group(|route| {
                route.get("/", jobs::index);
                route.get("/schedules", schedules::index);
                route.get("/webhooks", webhook_settings::index);
                route.get("/settings", job_settings::show);
                route.get("/{job}", jobs::show);
                route
                    .middleware(Throttle::per_minute(60).bucket("jobs-dashboard"))
                    .group(|route| {
                        route.post("/schedules/{schedule}/pause", schedules::pause);
                        route.post("/schedules/{schedule}/resume", schedules::resume);
                        route.post("/webhooks/{webhook}/test", webhook_settings::test);
                        route.post("/settings", job_settings::replace_secret);
                        route.post("/{job}/cancel", jobs::cancel);
                        route.post("/{job}/retry", jobs::retry);
                    });
            });
            route.prefix("/projects/{project}/users").group(|route| {
                route.get("/", end_users::index);
                route.get("/sign-in", sign_in_settings::show);
                route
                    .middleware(Throttle::per_minute(60).bucket("app-users"))
                    .group(|route| {
                        route.post("/", end_users::store);
                        route.put("/{end_user}", end_users::update);
                        route.delete("/{end_user}", end_users::destroy);
                        route.post("/sign-in/key", sign_in_settings::replace_key);
                    });
            });
            route.prefix("/projects/{project}/files").group(|route| {
                route.get("/", files::index);
                route.get("/open", files::open);
                route.delete("/", files::destroy);
            });
            route.get("/projects/{project}/secrets", secrets::index);
            route
                .post("/projects/{project}/secrets", secrets::store)
                .middleware(Throttle::per_minute(60).bucket("secrets"));
            route.delete("/projects/{project}/secrets/{name}", secrets::destroy);
            route.get("/projects/{project}/migrations", migrations::index);
            route.post("/projects/{project}/deploys/{deploy}/approve", migrations::approve);
            route.post("/projects/{project}/deploys/{deploy}/reject", migrations::reject);
        });
    });
}
