//! A project's folder: which project it belongs to, and the files that coding agents read.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agents;
use crate::problem::Problem;

const AGENTS: &str = include_str!("guide/AGENTS.md");
const SKILL: &str = include_str!("guide/SKILL.md");
/// What the skill's first file points to. Coding agents only read these when they need them.
const MORE: [(&str, &str); 4] = [
    ("sdk.md", include_str!("guide/sdk.md")),
    ("writing-agents.md", include_str!("guide/writing-agents.md")),
    ("background-work.md", include_str!("guide/background-work.md")),
    ("live-updates.md", include_str!("guide/live-updates.md")),
];
const START: &str = "<!-- stacship:start -->";
const END: &str = "<!-- stacship:end -->";

/// `stacship.toml`. It has no secrets and belongs in version control.
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub project: Option<String>,
    pub url: Option<String>,
    /// How users sign up. The server checks what's in it, so it can learn more settings than this command knows.
    pub auth: Option<toml::Table>,
    /// Where files go. Checked by the server, too.
    pub buckets: Option<toml::Table>,
    /// Work for the customer's own server or workers. Checked by the server, too.
    pub jobs: Option<toml::Table>,
    /// What starts at certain times. Checked by the server, too.
    pub schedules: Option<toml::Table>,
    /// What other services call. Checked by the server, too.
    pub webhooks: Option<toml::Table>,
    /// What starts when a row or file changes. Checked by the server, too.
    pub changes: Option<toml::Table>,
    /// The tables that apps can watch. Checked by the server, too.
    pub live: Option<toml::Table>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Files {
    pub migrations: BTreeMap<String, String>,
    pub policies: BTreeMap<String, String>,
    /// The SHA-256 of the compiled agents, or null without any.
    pub agents: Option<String>,
    /// `[auth]` of `stacship.toml`, or null for the defaults.
    pub auth: Option<toml::Table>,
    /// `[buckets]` of `stacship.toml`, or null for none.
    pub buckets: Option<toml::Table>,
    /// `[jobs]` of `stacship.toml`, or null for none.
    pub jobs: Option<toml::Table>,
    /// `[schedules]` of `stacship.toml`, or null for none.
    pub schedules: Option<toml::Table>,
    /// `[webhooks]` of `stacship.toml`, or null for none.
    pub webhooks: Option<toml::Table>,
    /// `[changes]` of `stacship.toml`, or null for none.
    pub changes: Option<toml::Table>,
    /// `[live]` of `stacship.toml`, or null for none.
    pub live: Option<toml::Table>,
}

/// The project's folder that `dir` is in, or `dir` itself if there is none.
pub fn closest(dir: &Path) -> PathBuf {
    let whole = fs::canonicalize(dir).unwrap_or_else(|_| dir.into());

    whole
        .ancestors()
        .find(|folder| folder.join("stacship.toml").is_file())
        .map_or_else(|| whole.clone(), Path::to_path_buf)
}

pub fn read_link(dir: &Path) -> Result<Link, Problem> {
    let path = dir.join("stacship.toml");

    match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).map_err(|error| Problem::file(&path, error.message())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Link::default()),
        Err(error) => Err(Problem::file(&path, error)),
    }
}

/// Say which project the folder belongs to. Settings that are there already stay, such as those of a copied example.
pub fn write_link(dir: &Path, project: &str, url: &str) -> Result<(), Problem> {
    let path = dir.join("stacship.toml");
    let settings = read(path.clone())?;
    let at = if settings.starts_with('[') {
        0
    } else {
        settings.find("\n[").map_or(settings.len(), |line| line + 1)
    };
    let (top, tables) = settings.split_at(at);
    // The old address belonged to no project...
    let top: String = top
        .split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with("url"))
        .collect();
    let space = if (top.clone() + tables).is_empty() { "" } else { "\n" };

    write(
        &path,
        &format!(
            "# The StacShip project of this folder. It has no secrets, so commit it.\nproject = \"{project}\"\nurl = \"{url}\"\n{space}{top}{tables}"
        ),
    )
}

/// The migrations, policies and settings to deploy. The caller adds the agents, if there are any.
pub fn read_files(dir: &Path, has_agents: bool) -> Result<Files, Problem> {
    let link = read_link(dir)?;
    let files = Files {
        migrations: read_folder(&dir.join("migrations"))?,
        policies: read_folder(&dir.join("policies"))?,
        agents: None,
        auth: link.auth,
        buckets: link.buckets,
        jobs: link.jobs,
        schedules: link.schedules.map(with_texts),
        webhooks: link.webhooks,
        changes: link.changes,
        live: link.live,
    };
    // Nothing at all is more likely the wrong folder than a project without tables...
    if files == Files::default() && !has_agents {
        return Err(Problem::new(
            "nothing_to_deploy",
            format!(
                "There are no migrations/*.sql, policies/*.sql or agents in {}.",
                dir.display()
            ),
            "Run this in your project's folder, or add a migration such as migrations/0001_menus.sql.",
        ));
    }

    Ok(files)
}

/// Dates and times as texts, because JSON has none.
fn with_texts(table: toml::Table) -> toml::Table {
    fn convert(value: toml::Value) -> toml::Value {
        match value {
            toml::Value::Datetime(time) => time.to_string().into(),
            toml::Value::Array(items) => items.into_iter().map(convert).collect::<Vec<_>>().into(),
            toml::Value::Table(table) => with_texts(table).into(),
            other => other,
        }
    }

    table.into_iter().map(|(name, value)| (name, convert(value))).collect()
}

fn read_folder(folder: &Path) -> Result<BTreeMap<String, String>, Problem> {
    if !folder.exists() {
        return Ok(BTreeMap::new());
    }
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(folder).map_err(|error| Problem::file(folder, error))? {
        let path = entry.map_err(|error| Problem::file(folder, error))?.path();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name.ends_with(".sql") && !name.starts_with('.') {
            let sql = fs::read_to_string(&path).map_err(|error| Problem::file(&path, error))?;
            files.insert(name.to_owned(), sql);
        }
    }

    Ok(files)
}

/// Write what coding agents need to know. Returns the files that changed, and what a person should look at.
///
/// Files that were there keep everything else that is in them.
pub fn write_guides(dir: &Path) -> Result<(Vec<String>, Vec<String>), Problem> {
    let (mut changed, mut notes) = (Vec::new(), Vec::new());
    let mut put = |name: &str, text: String| -> Result<(), Problem> {
        let path = dir.join(name);
        if fs::read_to_string(&path).is_ok_and(|current| current == text) {
            return Ok(());
        }
        changed.push(name.to_owned());
        write(&path, &text)
    };

    for folder in ["migrations", "policies"] {
        if !dir.join(folder).exists() {
            put(&format!("{folder}/.gitkeep"), String::new())?;
        }
    }
    let (package, package_notes) = agents::write_package(dir)?;
    put("AGENTS.md", with_section(&read(dir.join("AGENTS.md"))?, AGENTS))?;
    let version = format!(
        "<!-- Written by `stacship init`, version {}. -->\n",
        env!("CARGO_PKG_VERSION")
    );
    put(".claude/skills/stacship/SKILL.md", format!("{SKILL}\n{version}"))?;
    for (name, guide) in MORE {
        put(
            &format!(".claude/skills/stacship/{name}"),
            format!("{guide}\n{version}"),
        )?;
    }

    // Claude Code reads this file instead of AGENTS.md...
    let claude = read(dir.join("CLAUDE.md"))?;
    if claude.is_empty() {
        put("CLAUDE.md", "@AGENTS.md\n".into())?;
    } else if !claude.contains("@AGENTS.md") {
        notes.push("Add the line `@AGENTS.md` to CLAUDE.md, so Claude Code knows about StacShip.".into());
    }
    match with_mcp_server(&read(dir.join(".mcp.json"))?) {
        Some(text) => put(".mcp.json", text)?,
        None => notes.push(".mcp.json isn't valid JSON, so the MCP server wasn't added to it.".into()),
    }

    changed.extend(package);
    notes.extend(package_notes);

    Ok((changed, notes))
}

pub fn read(path: PathBuf) -> Result<String, Problem> {
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(Problem::file(&path, error)),
    }
}

pub fn write(path: &Path, text: &str) -> Result<(), Problem> {
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(path, text))
        .map_err(|error| Problem::file(path, error))
}

/// Replace our part of a file, or add it at the end.
fn with_section(text: &str, section: &str) -> String {
    let section = format!("{START}\n{}\n{END}", section.trim());
    let found = text
        .find(START)
        .and_then(|start| text[start..].find(END).map(|end| (start, start + end + END.len())));

    match found {
        Some((start, end)) => format!("{}{section}{}", &text[..start], &text[end..]),
        None if text.trim().is_empty() => format!("{section}\n"),
        None => format!("{}\n\n{section}\n", text.trim_end()),
    }
}

/// `None` when the file is something else than a JSON object.
fn with_mcp_server(text: &str) -> Option<String> {
    let mut config: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).ok()?
    };
    let servers = config
        .as_object_mut()?
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    if servers.contains_key("stacship") {
        return Some(text.to_owned());
    }
    servers.insert("stacship".into(), json!({ "command": "stacship", "args": ["mcp"] }));

    serde_json::to_string_pretty(&config).ok().map(|text| text + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_added_to_settings_that_are_there() {
        let dir = std::env::temp_dir().join(format!("stacship-link-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stacship.toml");
        write_link(&dir, "p_1", "http://localhost").unwrap();
        let new = fs::read_to_string(&path).unwrap();
        assert!(new.ends_with("url = \"http://localhost\"\n"), "{new}");

        for before in [
            "[live]\ntables = [\"items\"]\n",
            "# Mine\nurl = \"http://old\"\n\n# Lists\n[live]\ntables = [\"items\"]\n",
        ] {
            fs::write(&path, before).unwrap();
            write_link(&dir, "p_1", "http://localhost").unwrap();
            let link = read_link(&dir).unwrap();
            assert_eq!(link.project.as_deref(), Some("p_1"));
            assert_eq!(link.url.as_deref(), Some("http://localhost"));
            assert!(link.live.is_some());
            assert_eq!(
                before.contains("# Mine"),
                fs::read_to_string(&path).unwrap().contains("# Mine")
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn our_part_of_a_file_is_replaced_and_the_rest_is_kept() {
        assert_eq!(with_section("", "new"), format!("{START}\nnew\n{END}\n"));
        let once = with_section("# Mine\n", "old");
        assert_eq!(once, format!("# Mine\n\n{START}\nold\n{END}\n"));
        let twice = with_section(&format!("{once}\nMore\n"), "new");
        assert_eq!(twice, format!("# Mine\n\n{START}\nnew\n{END}\n\nMore\n"));
    }

    #[test]
    fn settings_are_sent_as_they_are_written() {
        let link: Link = toml::from_str(
            "project = \"p_x\"\n[auth]\nname = \"Shop\"\nsign_up = false\n[buckets.photos]\npublic = true\n\
             [jobs.send-invoice]\ntimeout = \"90s\"\nat_once = 3\n\
             [schedules.daily]\ncron = \"0 8 * * *\"\nstarts = \"report\"\ninput = { since = 2027-01-01 }\n\
             [webhooks.stripe]\nverify = \"stripe\"\nsecret = \"STRIPE_WEBHOOK\"\nstarts = \"pay\"\n\
             [changes.tag]\ntable = \"photos\"\non = [\"insert\"]\nstarts = \"tag\"\n\
             [live]\ntables = [\"orders\"]\n",
        )
        .unwrap();
        let files = Files {
            auth: link.auth,
            buckets: link.buckets,
            jobs: link.jobs,
            schedules: link.schedules.map(with_texts),
            webhooks: link.webhooks,
            changes: link.changes,
            live: link.live,
            ..Files::default()
        };
        let sent = json!({
            "migrations": {}, "policies": {}, "agents": null, "auth": { "name": "Shop", "sign_up": false },
            "buckets": { "photos": { "public": true } },
            "jobs": { "send-invoice": { "timeout": "90s", "at_once": 3 } },
            "schedules": { "daily": { "cron": "0 8 * * *", "starts": "report", "input": { "since": "2027-01-01" } } },
            "webhooks": { "stripe": { "verify": "stripe", "secret": "STRIPE_WEBHOOK", "starts": "pay" } },
            "changes": { "tag": { "table": "photos", "on": ["insert"], "starts": "tag" } },
            "live": { "tables": ["orders"] },
        });
        assert_eq!(serde_json::to_value(files).unwrap(), sent);
        assert_eq!(serde_json::to_value(Files::default()).unwrap()["auth"], Value::Null);
        assert!(toml::from_str::<Link>("[other]").is_err());
    }

    #[test]
    fn a_project_is_found_from_the_folders_inside_it() {
        let shop = std::env::temp_dir().join(format!("stacship-closest-{}", std::process::id()));
        let inside = shop.join("agents/src");
        fs::create_dir_all(&inside).unwrap();
        let shop = fs::canonicalize(&shop).unwrap();
        let inside = fs::canonicalize(&inside).unwrap();
        assert_eq!(closest(&inside), inside);

        fs::write(shop.join("stacship.toml"), "").unwrap();
        assert_eq!(closest(&inside), shop);
        assert_eq!(closest(&shop), shop);

        // The closest one wins...
        fs::write(shop.join("agents/stacship.toml"), "").unwrap();
        assert_eq!(closest(&inside), shop.join("agents"));
        fs::remove_dir_all(&shop).unwrap();
    }

    #[test]
    fn the_guides_name_commands_and_files_that_exist() {
        for guide in [AGENTS, SKILL].into_iter().chain(MORE.map(|(_, guide)| guide)) {
            for command in guide.split("`stacship ").skip(1) {
                let word = command.split([' ', '`']).next().unwrap();
                assert!(crate::USAGE.contains(&format!("\n  {word} ")), "{word}");
            }
        }
        for (name, guide) in MORE {
            assert!(AGENTS.contains(&format!("skills/stacship/{name}")), "{name}");
            assert!(SKILL.contains(&format!("({name})")), "{name}");
            for (link, _) in guide.match_indices("](") {
                let link = guide[link + 2..].split(')').next().unwrap();
                let exists = link == "SKILL.md" || MORE.iter().any(|(name, _)| *name == link);
                assert!(exists, "{name}: {link}");
            }
        }
    }

    #[test]
    fn other_mcp_servers_stay() {
        let text = with_mcp_server(r#"{ "mcpServers": { "z": { "command": "z" } }, "more": 1 }"#).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(config["mcpServers"]["z"]["command"], "z");
        assert_eq!(config["mcpServers"]["stacship"]["args"], json!(["mcp"]));
        assert_eq!(config["more"], 1);
        assert_eq!(with_mcp_server(&text).unwrap(), text);

        assert_eq!(with_mcp_server("{ // comment\n }"), None);
        assert_eq!(with_mcp_server("[]"), None);
    }
}
