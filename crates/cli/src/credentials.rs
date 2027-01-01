//! Logins and keys of this computer. They are kept outside of the project's folder, so they can't be committed.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::problem::Problem;

/// By the address of the server, so a key is never sent to another one.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Credentials {
    /// Where this person signed in last by naming the address. For folders that name no server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default)]
    servers: BTreeMap<String, Known>,
    #[serde(skip)]
    path: PathBuf,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Known {
    /// Stands for the person who approved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// A sign-in that waits for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    /// A secret key for each project.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Waiting {
    pub code: String,
    pub secret: String,
    pub url: String,
}

impl Credentials {
    pub fn load(home: &Path) -> Result<Self, Problem> {
        let path = home.join("credentials.json");
        let mut credentials: Self = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| Problem::file(&path, error))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(Problem::file(&path, error)),
        };
        credentials.path = path;

        Ok(credentials)
    }

    pub fn of(&mut self, url: &str) -> &mut Known {
        self.servers.entry(url.to_owned()).or_default()
    }

    pub fn save(&self) -> Result<(), Problem> {
        let text = serde_json::to_string_pretty(self).map_err(|error| Problem::file(&self.path, error))?;

        write_private(&self.path, &text)
    }
}

/// Replace a file in one go, so that only this user can read it and nobody sees half of it.
pub fn write_private(path: &Path, text: &str) -> Result<(), Problem> {
    let problem = |error| Problem::file(path, error);
    if let Some(folder) = path.parent().filter(|folder| !folder.as_os_str().is_empty()) {
        fs::create_dir_all(folder).map_err(problem)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(name);

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }

    written.map_err(problem)
}
