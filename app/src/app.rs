use laravel::config::mail::MailerConfig;
use laravel::foundation::{ApplicationBuilder, Host};
use laravel::time::ToSpan;
use laravel::{Application, inertia, model};

use laravel::http::middleware::TrimStrings;

use crate::config::services::Proxies;
use crate::config::smtp::Smtp;
use crate::errors;
use crate::http::middleware::{HandleInertiaRequests, remember_person};
use crate::models::User;
use crate::routes;
use crate::services::heartbeats::{self, Process};
use crate::services::smtp::SmtpTransport;
use crate::services::{
    database_space, emails, file_cleaning, job_delivery, live_feed, metering, row_changes, schedules, watchdog,
};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_config(|config, _| {
            config
                .mail
                .add_mailer(emails::OWN_MAILER, MailerConfig::custom(emails::OWN_MAILER))
                .add_mailer("smtp", MailerConfig::custom("smtp"));
        })
        .with_services(|app| {
            app.mail()
                .extend(emails::OWN_MAILER, async |_, _| Ok(emails::OwnTransport));
            app.mail().extend("smtp", async |app, _| {
                SmtpTransport::new(app.config().section::<Smtp>())
            });
        })
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
            // For `stacship login`...
            auth.tokens().prefix("stacship_login_");
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .routes(routes::hooks::routes)
                .routes(routes::server::routes)
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_ticks(|ticks, _| {
            // Only in one of the workers. The others have their hands full with agents...
            let delivers = |host: &Host| match host {
                Host::Worker { queues, .. } => queues.iter().any(|queue| queue == "default"),
                _ => false,
            };
            for process in Process::ALL {
                ticks
                    .every(heartbeats::EVERY_SECONDS.seconds(), move || async move {
                        Ok(process.beat()?)
                    })
                    .name(format!("server:beat:{}", process.name()))
                    .immediately()
                    .when(move |host| process.is(host));
            }
            ticks
                .every(250.milliseconds(), job_delivery::deliver)
                .name("jobs:deliver")
                .when(delivers);
            ticks
                .every(1.second(), schedules::start_due)
                .name("schedules:start")
                .when(delivers);
            ticks
                .every(1.second(), row_changes::recover)
                .name("changes:recover")
                .when(delivers);
            ticks
                .every(2.seconds(), file_cleaning::clean_some)
                .name("storage:clean")
                .when(delivers);
            ticks
                .every(10.seconds(), live_feed::clean)
                .name("live:clean")
                .when(delivers);
            ticks
                .every(1.second(), database_space::clean)
                .name("databases:clean")
                .when(delivers);
            ticks
                .every(100.milliseconds(), watchdog::watch)
                .name("databases:watch")
                .when(delivers);
            // Every process has counted something...
            ticks
                .every(5.seconds(), metering::save)
                .name("usage:save")
                .run_on_shutdown();
            ticks
                .every(5.seconds(), job_delivery::expire)
                .name("jobs:expire")
                .when(delivers);
        })
        .with_errors(|errors, _| errors::configure(errors))
        .with_middleware(|middleware, config| {
            // Otherwise anyone could choose the address that limits and "Activity" see...
            let proxies = &config.section::<Proxies>().trusted;
            if !proxies.is_empty() {
                middleware.trust_proxies(proxies);
                middleware.trust_forwarded_headers(["X-Forwarded-For", "X-Forwarded-Proto"]);
            }
            // Error messages count its lines...
            middleware.replace(TrimStrings::except(["sql"]));
            middleware.web(|web| {
                web.append(remember_person);
                web.append(inertia::middleware(HandleInertiaRequests));
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
