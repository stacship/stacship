use laravel::auth::MustVerifyEmail;
use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::config::contact;
use crate::models::{Membership, Team, User};

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let teams = match &user {
            Some(user) => {
                Team::query()
                    .has_where(Team::memberships, Membership::user_id.eq(user.id))
                    .order_by(Team::name)
                    .get()
                    .await?
            }
            None => Vec::new(),
        };

        Ok(props! {
            name => laravel::config().app.name.clone(),
            version => env!("CARGO_PKG_VERSION"),
            source => contact::source(),
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            user => user.map(|user| json!({
                "name": user.name,
                "email": user.email,
                "confirmed": user.has_verified_email(),
            })),
            teams => teams.iter().map(|team| json!({ "name": team.name, "slug": team.slug })).collect::<Vec<_>>(),
        })
    }

    /// Keeps the back button from showing a user's pages after they log out.
    fn configure(&self, config: inertia::Config) -> inertia::Config {
        config.encrypt_history(true)
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
