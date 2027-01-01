use laravel::model::model;
use laravel::time::Timestamp;

/// A command line that waits for a person to sign it in. It's gone once that happened.
#[model]
pub struct CliLogin {
    pub id: u64,
    /// What the command line calls itself, such as the computer's name.
    pub name: String,
    /// Shown in the terminal and in the dashboard, so the person can see that both are the same.
    pub code: String,
    /// Of the secret that only the command line knows.
    #[serde(skip)]
    pub hash: String,
    /// Who approved it.
    pub user_id: Option<u64>,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}
