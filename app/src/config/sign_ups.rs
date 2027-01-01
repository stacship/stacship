use laravel::config::Section;

/// Who can make an account here.
#[derive(Clone, Debug, Section)]
pub struct SignUps {
    /// New accounts in 24 hours, for the whole server. After that, people can leave their address. With `0`, nobody can
    /// sign up without an invitation.
    #[env("SIGN_UPS_A_DAY")]
    pub a_day: Option<i64>,
}
