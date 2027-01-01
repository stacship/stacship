//! Who makes a request, for "Activity". `ApiKeys` in `guards.rs` does the same for keys.

use laravel::auth::Auth;
use laravel::http::{Next, Request, Response, middleware};

use crate::models::User;
use crate::services::audit;

#[middleware]
pub async fn remember_person(request: Request, next: Next) -> laravel::Result<Response> {
    audit::comes_from(request.ip().to_string());
    if let Some(user) = request.user::<User>().await? {
        audit::acts_as(&user, None);
    }

    Ok(next.run(request).await)
}

/// The same for `stacship login`, whose token has a name.
#[middleware]
pub async fn remember_login(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    audit::comes_from(request.ip().to_string());
    if let (Some(user), Some(token)) = (auth.user().await?, auth.token().await?) {
        audit::acts_as(&user, Some(token.name.clone()));
    }

    Ok(next.run(request).await)
}
