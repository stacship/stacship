//! The people who have an account in the project's app.

use std::fs;
use std::io::ErrorKind;

use serde_json::{Value, json};

use crate::actions::{Context, git_note, variable, with_variable};
use crate::credentials::write_private;
use crate::problem::Problem;
use crate::server::{encode, with_query};

/// The line of a file that has the password of test users.
pub const PASSWORD: &str = "USER_PASSWORD";

#[derive(Debug, Default)]
pub struct Search {
    /// Only users whose address contains this.
    pub text: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

impl Context {
    pub fn list_users(&self, search: &Search) -> Result<Value, Problem> {
        let path = with_query(
            "/auth/users",
            &[
                ("search", search.text.clone()),
                ("limit", search.limit.map(|limit| limit.to_string())),
                ("offset", search.offset.map(|offset| offset.to_string())),
            ],
        );

        self.with_key(|server, key| server.get(&path, key))
    }

    /// One user, by ID or email.
    pub fn user(&self, who: &str) -> Result<Value, Problem> {
        if is_user_id(who) {
            return self.with_key(|server, key| server.get(&format!("/auth/users/{who}"), key));
        }
        let path = format!("/auth/users?email={}", encode(who));
        let found = self.with_key(|server, key| server.get(&path, key))?;

        found["users"].get(0).cloned().ok_or_else(|| {
            Problem::new(
                "not_found",
                format!("There is no user `{who}`."),
                "Use an ID or a whole address. `stacship users --search <text>` finds users by a part of it.",
            )
        })
    }

    /// Add a user. With `env_file`, they get the password in that file, which is made up if there is none.
    pub fn create_user(&self, email: &str, role: Option<&str>, env_file: Option<&str>) -> Result<Value, Problem> {
        let mut note = None;
        let password = match env_file {
            None => None,
            Some(name) => {
                let path = self.inside(name)?;
                let text = match fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
                    Err(error) => return Err(Problem::file(&path, error)),
                };
                note = git_note(&self.dir, &path, name);
                Some(match variable(&text, PASSWORD) {
                    Some(password) => password,
                    None => {
                        let password = random_password()?;
                        write_private(&path, &with_variable(&text, PASSWORD, &password))?;
                        password
                    }
                })
            }
        };

        let body = json!({ "email": email, "password": password, "role": role });
        let mut user = self.send("/auth/users", &body)?;
        if let Some(name) = env_file {
            user["password"] = json!(format!("in {name} as {PASSWORD}"));
        }
        if let Some(note) = note {
            user["note"] = json!(note);
        }

        Ok(user)
    }

    pub fn update_user(&self, who: &str, role: Option<&str>, blocked: Option<bool>) -> Result<Value, Problem> {
        let path = self.user_path(who)?;
        let mut body = json!({});
        if let Some(role) = role {
            body["role"] = role.into();
        }
        if let Some(blocked) = blocked {
            body["blocked"] = blocked.into();
        }

        self.with_key(|server, key| server.patch(&path, key, &body))
    }

    pub fn delete_user(&self, who: &str) -> Result<Value, Problem> {
        let path = self.user_path(who)?;

        self.with_key(|server, key| server.delete(&path, key))
    }

    /// How people sign in, and what's still missing for it.
    pub fn sign_in_settings(&self) -> Result<Value, Problem> {
        self.with_key(|server, key| server.get("/auth/settings", key))
    }

    fn user_path(&self, who: &str) -> Result<String, Problem> {
        if is_user_id(who) {
            return Ok(format!("/auth/users/{who}"));
        }
        let user = self.user(who)?;

        Ok(format!(
            "/auth/users/{}",
            encode(user["id"].as_str().unwrap_or_default())
        ))
    }
}

/// Whether it looks like `6f1c9d0e-3b52-4c1a-9a57-2f0f3f5f8b11`. The server knows whether the user exists.
pub fn is_user_id(text: &str) -> bool {
    let parts: Vec<_> = text.split('-').map(str::len).collect();

    parts == [8, 4, 4, 4, 12] && text.chars().all(|char| char == '-' || char.is_ascii_hexdigit())
}

fn random_password() -> Result<String, Problem> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| {
        Problem::new(
            "no_randomness",
            format!("This computer gave no random numbers: {error}."),
            format!("Write a line `{PASSWORD}=…` to the file yourself."),
        )
    })?;

    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
