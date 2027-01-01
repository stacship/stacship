use laravel::http::{Next, Request, Response, middleware};

use crate::services::dashboard_access;

/// Refuse whoever comes from an address that `DASHBOARD_ACCESS` doesn't have.
#[middleware]
pub async fn limit_dashboard(request: Request, next: Next) -> laravel::Result<Response> {
    if !dashboard_access::is_open_for(request.ip()) {
        laravel::abort!(403, "The dashboard can't be opened from here.");
    }

    Ok(next.run(request).await)
}
