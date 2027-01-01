use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::metrics;

/// For whoever runs this server.
pub fn routes(route: &mut Router) {
    // Its token could be guessed otherwise...
    route
        .get("/metrics", metrics::show)
        .middleware(Throttle::per_minute(60).bucket("metrics"));
}
