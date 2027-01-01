use app::models::{Role, Team, User};
use laravel::auth::ResetPasswordEmail;
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn signing_up_creates_a_team_the_user_owns(app: Application) -> laravel::Result<()> {
    let response = app
        .post("/register")
        .form([
            ("name", "Ada"),
            ("email", "Ada@Example.com"),
            ("password", "correct horse"),
        ])
        .await;
    response.assert_redirect_to("/dashboard").assert_authenticated();

    let user = User::first_where(User::email.eq("ada@example.com")).await?.unwrap();
    let team = Team::query().first_or_fail().await?;
    assert_eq!(team.name, "Ada's team");
    assert_eq!(team.role_of(&user).await?, Some(Role::Owner));

    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_redirect_to(format!("/teams/{}/projects", team.slug));

    Ok(())
}

#[laravel::test]
async fn sign_up_refuses_a_taken_email_and_a_short_password(app: Application) -> laravel::Result<()> {
    create!(User::factory() { email: "ada@example.com" }).await?;

    app.post("/register")
        .form([("name", "Ada"), ("email", "ADA@example.com"), ("password", "short")])
        .await
        .assert_invalid(&["email", "password"])
        .assert_guest();

    Ok(())
}

#[laravel::test]
async fn logging_in_and_out(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: "correct horse" }).await?;

    app.post("/login")
        .form([("email", user.email.as_str()), ("password", "wrong")])
        .await
        .assert_invalid(&["email"])
        .assert_guest();
    let response = app
        .post("/login")
        .form([("email", user.email.as_str()), ("password", "correct horse")])
        .await;
    response.assert_redirect_to("/dashboard").assert_authenticated_as(&user);

    app.post("/logout").with_cookies_from(&response).await.assert_guest();

    Ok(())
}

#[laravel::test]
async fn a_forgotten_password_can_be_reset(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let mail = mail::fake();
    app.post("/forgot-password")
        .form([("email", user.email.as_str())])
        .await;
    let sent = mail.queued::<ResetPasswordEmail>();
    let token = sent[0].mailable().token.clone();

    app.get(format!("/reset-password/{token}")).await.assert_ok();
    app.post("/reset-password")
        .form([
            ("token", token.as_str()),
            ("email", user.email.as_str()),
            ("password", "correct horse"),
        ])
        .await
        .assert_redirect_to("/login");
    app.post("/login")
        .form([("email", user.email.as_str()), ("password", "correct horse")])
        .await
        .assert_authenticated_as(&user);

    Ok(())
}

#[laravel::test]
async fn guests_are_sent_to_log_in(app: Application) -> laravel::Result<()> {
    let team = Team::factory().create().await?;

    for path in ["projects", "projects/create", "members", "settings"] {
        app.get(format!("/teams/{}/{path}", team.slug))
            .await
            .assert_redirect_to("/login");
    }

    Ok(())
}
