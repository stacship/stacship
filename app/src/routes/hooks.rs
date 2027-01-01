use laravel::http::middleware::{LimitBody, Throttle};
use laravel::prelude::*;

use crate::http::handlers::webhooks;

/// Outside of `web` and `api`: other services call these, without a session, a key or a token.
pub fn routes(route: &mut Router) {
    route
        .post("/hooks/{project}/{webhook}", webhooks::store)
        .middleware(LimitBody::megabytes(1))
        .middleware(Throttle::per_minute(3000).bucket("webhooks"));
    // Asked once while it's set up, and its token could be guessed...
    route
        .get("/hooks/{project}/{webhook}", webhooks::show)
        .middleware(Throttle::per_minute(30).bucket("webhook-questions"));
}
