use laravel::config;
use laravel::config::cors::{Allowed, Cors};
use laravel::time::ToSpan;

#[config::section]
fn cors() -> Cors {
    Cors {
        paths: vec!["api/*".to_owned()],
        methods: Allowed::Any,
        origins: Allowed::Any,
        origin_patterns: Vec::new(),
        headers: Allowed::Any,
        // Errors tell the caller to look at these...
        exposed_headers: ["retry-after", "x-request-id"]
            .map(|name| name.parse().expect("a header name"))
            .to_vec(),
        max_age: Some(0.seconds().into()),
        credentials: false,
    }
}
