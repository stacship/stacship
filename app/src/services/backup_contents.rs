//! What is in a copy of a project's database, and how it gets into an empty one.
//!
//! A copy holds functions that the customer wrote, and Postgres runs some of them while it restores: for checks, indexes
//! and columns that are computed. So the superuser never restores anything. What StacShip itself needs is made by our own
//! SQL, and everything else is restored as the project's own roles, which can do no more than in a deploy.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;

use laravel::db::AssertSqlSafe;
use laravel::str;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, BufReader};

use super::backup_storage::{Key, Vault};
use super::data_api::quote;
use super::postgres_tools::{self, Login};
use super::project_copies::Beside;
use super::provisioning::{ProjectRef, ProjectServer};
use crate::models::{Project, ProjectBackup};

/// Schemas that our own SQL makes.
const OURS: [&str; 3] = ["auth", "stacship_work", "storage"];
/// What a copy has of them, but a restored database doesn't get: sessions, codes, and changes that weren't handled yet.
const LEFT_OUT: [&str; 4] = [
    "auth.sessions",
    "auth.codes",
    "auth.web_sign_ins",
    "stacship_work.outbox*",
];
/// Which of our tables' rows a restored database gets, by the login role that may add them.
const PEOPLE: [&str; 2] = ["users", "identities"];
/// How often to look at the size of a database that is being filled.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// A customer's function could write without end while it's restored.
const MAX_GROWTH: i64 = 1_000_000_000;

/// Start copying a database. What it says is the copy.
pub(super) fn dump(login: &Login) -> laravel::Result<postgres_tools::Running> {
    // It only waits a moment for a deploy, so that nobody waits for both...
    let arguments = ["--format=custom", "--compress=zstd:3", "--lock-wait-timeout=5000"];

    postgres_tools::start("pg_dump", &arguments, Some(login))
}

/// Who restores an entry of a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Nobody, because our own SQL made it.
    Ours,
    People,
    Files,
    Theirs,
}

/// An entry in the table of contents, such as `215; 1259 16390 TABLE public notes p_x_owner`.
struct Entry<'a> {
    line: &'a str,
    /// Without the numbers.
    what: &'a str,
    owner: &'a str,
}

impl<'a> Entry<'a> {
    fn read(line: &'a str) -> Option<Self> {
        let (number, rest) = line.split_once("; ")?;
        number.parse::<u64>().ok()?;
        let (_, rest) = rest.split_once(' ')?;
        let (_, what) = rest.split_once(' ')?;
        // Names of roles have no spaces here...
        let (what, owner) = what.rsplit_once(' ')?;

        Some(Self { line, what, owner })
    }

    /// `in_ours` is whether it's in one of our schemas. Names can contain anything, so the text alone can't tell that.
    fn part(&self, in_ours: bool, start_is_ours: bool) -> Part {
        if in_ours {
            return self.part_in_ours();
        }
        let is_about = |schema: &str| {
            ["SCHEMA - ", "ACL - SCHEMA ", "COMMENT - SCHEMA "]
                .iter()
                .any(|kind| self.what.strip_prefix(kind) == Some(schema))
        };
        let is_start = matches!(self.what, "FUNCTION stacship start(text, jsonb)" | "SCHEMA - stacship");
        if self.what.starts_with("EVENT TRIGGER - ")
            || self.what == "SCHEMA - public"
            // We closed some of Postgres's own functions. Nobody can make a schema that starts with `pg_`...
            || self.what.starts_with("ACL pg_catalog ")
            || OURS.into_iter().any(is_about)
            || (start_is_ours && is_start)
        {
            return Part::Ours;
        }

        Part::Theirs
    }

    fn part_in_ours(&self) -> Part {
        // The kind is in capitals, and our schemas aren't...
        let schema = self
            .what
            .split(' ')
            .position(|word| word.chars().any(|letter| letter.is_ascii_lowercase()))
            .unwrap_or_default();
        let kind = self.what.split(' ').take(schema).collect::<Vec<_>>().join(" ");
        let mut rest = self.what.splitn(schema + 2, ' ').skip(schema);
        let (schema, name) = (rest.next().unwrap_or_default(), rest.next().unwrap_or_default());
        match (kind.as_str(), schema) {
            ("TABLE DATA", "auth") if PEOPLE.contains(&name) => Part::People,
            ("TABLE DATA", "storage") => Part::Files,
            // Customers decide who sees and changes files, and a deploy adds triggers for `[changes]` and `[live]`...
            ("POLICY", "storage") => Part::Theirs,
            ("COMMENT", "storage") if name.starts_with("POLICY ") => Part::Theirs,
            ("ACL", "storage") if !name.starts_with("FUNCTION ") => Part::Theirs,
            ("TRIGGER", "storage") if name != "files stacship_file_deleted" => Part::Theirs,
            _ => Part::Ours,
        }
    }
}

/// The table of contents, cut into who restores what.
struct Contents {
    users: String,
    /// How they sign in elsewhere. Postgres checks right away that their user is there, and a copy that is streamed can
    /// only be restored in its own order, so they come later.
    identities: String,
    files: String,
    theirs: String,
    /// All that [`LEFT_OUT`] doesn't name.
    compared: String,
    /// Whether `stacship.start` is still ours. Customers can replace it.
    start_is_ours: bool,
}

impl Contents {
    async fn read(copy: &Copy<'_>, owner: &str) -> laravel::Result<Self> {
        let all = copy.list(&[]).await?;
        let ours = copy
            .list(&["--schema=auth", "--schema=stacship_work", "--schema=storage"])
            .await?;

        Ok(Self::cut(&all, &ours, owner))
    }

    fn cut(all: &str, ours: &str, owner: &str) -> Self {
        let entries: Vec<_> = all.lines().filter_map(Entry::read).collect();
        let ours: HashSet<_> = ours.lines().filter_map(Entry::read).map(|entry| entry.line).collect();
        let start_is_ours = entries
            .iter()
            .any(|entry| entry.what == "FUNCTION stacship start(text, jsonb)" && entry.owner != owner);
        let mut contents = Self {
            users: String::new(),
            identities: String::new(),
            files: String::new(),
            theirs: String::new(),
            compared: String::new(),
            start_is_ours,
        };
        for entry in entries {
            let in_ours = ours.contains(entry.line);
            let part = entry.part(in_ours, start_is_ours);
            let is_left_out = in_ours
                && part == Part::Ours
                && (entry.what.starts_with("TABLE DATA ") || entry.what.starts_with("SEQUENCE SET "));
            if !is_left_out {
                add(&mut contents.compared, entry.line);
            }
            match part {
                Part::Ours => {}
                Part::People if entry.what == "TABLE DATA auth users" => add(&mut contents.users, entry.line),
                Part::People => add(&mut contents.identities, entry.line),
                Part::Files => add(&mut contents.files, entry.line),
                Part::Theirs => add(&mut contents.theirs, entry.line),
            }
        }

        contents
    }
}

fn add(list: &mut String, line: &str) {
    list.push_str(line);
    list.push('\n');
}

/// A copy in the storage.
pub(super) struct Copy<'a> {
    vault: &'a Vault,
    backup: &'a ProjectBackup,
    key: Key,
}

impl<'a> Copy<'a> {
    pub fn new(vault: &'a Vault, backup: &'a ProjectBackup) -> laravel::Result<Self> {
        Ok(Self {
            vault,
            backup,
            key: Key::read(&backup.key)?,
        })
    }

    async fn give_to(&self, mut program: postgres_tools::Running) -> laravel::Result<()> {
        let mut input = program.input()?;
        // These are large, and a thread's stack isn't...
        let given = Box::pin(
            self.vault
                .read(self.backup.object, self.backup.size, &self.key, &mut input),
        )
        .await;
        drop(input);

        postgres_tools::finish_fed(program, given).await
    }

    async fn list(&self, more: &[&str]) -> laravel::Result<String> {
        let mut program = postgres_tools::start("pg_restore", &[&["--list", "--format=custom"], more].concat(), None)?;
        let mut output = program.output()?;
        let mut text = String::new();
        let (read, given) = tokio::join!(output.read_to_string(&mut text), self.give_to(program));
        given?;
        read?;

        Ok(text)
    }

    /// Restore these entries, all or none.
    async fn restore(&self, entries: &str, login: &Login, role: Option<&str>) -> laravel::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let list = ListFile::new(entries)?;
        let (list, role) = (list.argument(), role.map(|role| format!("--role={role}")));
        let mut arguments = vec!["--format=custom", "--single-transaction", "--no-owner", &list];
        arguments.extend(role.as_deref());

        self.give_to(postgres_tools::start("pg_restore", &arguments, Some(login))?)
            .await
    }

    /// Fill a database that [`ProjectServer::create_beside`] made. Nothing of the customer runs as anyone but them.
    pub async fn fill(&self, server: &ProjectServer, project: &Project, beside: Beside) -> laravel::Result<()> {
        let database = beside.of(&ProjectRef::new(&project.reference)?);
        let most = self.backup.database_size * 3 + MAX_GROWTH;
        let too_large = async {
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                match server.size_of(&database).await {
                    Ok(size) if size > most => return,
                    Ok(_) => {}
                    Err(error) => laravel::report(error),
                }
            }
        };

        tokio::select! {
            done = Box::pin(self.fill_all(server, project, &database)) => done,
            () = too_large => Err(laravel::Error::msg("the database became much larger than the one that was copied")),
        }
    }

    async fn fill_all(&self, server: &ProjectServer, project: &Project, database: &str) -> laravel::Result<()> {
        let reference = ProjectRef::new(&project.reference)?;
        let password = &*project.database_password;
        let owner = reference.owner();
        let contents = Contents::read(self, &owner).await?;
        self.take_away_defaults(server, project, database, contents.start_is_ours)
            .await?;

        let people = server.login_beside(&reference.auth_login(), password, database)?;
        self.restore(&contents.users, &people, None).await?;
        self.restore(&contents.identities, &people, None).await?;
        let login = server.login_beside(&reference.login(), password, database)?;
        self.restore(&contents.files, &login, Some(&owner)).await?;
        self.restore(&contents.theirs, &login, Some(&owner)).await?;

        let connection = server.login_to(&reference, password, database)?;
        for setting in &self.backup.details.settings {
            let Some((name, value)) = setting.split_once('=') else {
                continue;
            };
            let sql = format!(
                "SET ROLE {}; ALTER DATABASE {} SET {name} = {}",
                quote(&owner),
                quote(database),
                setting_value(name, value)
            );
            connection.query(AssertSqlSafe(sql)).unprepared().await?;
        }
        // Without it, the first queries would be planned as if every table were empty...
        connection
            .query(AssertSqlSafe(format!(
                "SET ROLE {}; SET client_min_messages = error; ANALYZE",
                quote(&owner)
            )))
            .unprepared()
            .await?;
        connection.close().await;

        Ok(())
    }

    /// The owner may have taken permissions away that a new project has, so they only come from the copy.
    async fn take_away_defaults(
        &self,
        server: &ProjectServer,
        project: &Project,
        database: &str,
        start_is_ours: bool,
    ) -> laravel::Result<()> {
        let reference = ProjectRef::new(&project.reference)?;
        let users = [reference.anon(), reference.authenticated(), reference.service()]
            .map(|role| quote(&role))
            .join(", ");
        let mut sql = format!(
            "SET ROLE {};
             REVOKE ALL ON SCHEMA public FROM PUBLIC, {users};
             ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON TABLES FROM {users};
             ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON SEQUENCES FROM {users};",
            quote(&reference.owner())
        );
        if self.backup.schema_version >= 5 {
            sql.push_str(&format!("REVOKE ALL ON storage.files FROM {users};"));
        }
        if !start_is_ours {
            sql.push_str("DROP SCHEMA IF EXISTS stacship CASCADE;");
        }
        let connection = server.login_to(&reference, &project.database_password, database)?;
        connection.query(AssertSqlSafe(sql)).unprepared().await?;
        connection.close().await;

        Ok(())
    }

    /// Whether a restored database has everything that the copy has, down to every row. Says the first difference.
    pub async fn compare(&self, server: &ProjectServer, project: &Project, beside: Beside) -> laravel::Result<()> {
        let reference = ProjectRef::new(&project.reference)?;
        let contents = Contents::read(self, &reference.owner()).await?;
        let list = ListFile::new(&contents.compared)?;
        let mut copy = postgres_tools::start(
            "pg_restore",
            &["--format=custom", "--restrict-key=x", "--file=-", &list.argument()],
            None,
        )?;
        let login = server.login_for_copies(&beside.of(&reference)).await?;
        let left_out = LEFT_OUT.map(|table| format!("--exclude-table-data={table}"));
        let mut arguments = vec!["--format=plain", "--restrict-key=x"];
        arguments.extend(left_out.iter().map(String::as_str));
        let mut restored = postgres_tools::start("pg_dump", &arguments, Some(&login))?;
        let (expected, found) = (copy.output()?, restored.output()?);

        let (same, given) = tokio::join!(
            find_difference(BufReader::new(expected), BufReader::new(found)),
            self.give_to(copy)
        );
        if let Some(difference) = same? {
            return Err(laravel::Error::msg(difference));
        }
        given?;

        restored.finish().await
    }
}

/// The first line that isn't the same in both. A row isn't repeated, because it's a customer's.
async fn find_difference(
    mut expected: impl AsyncBufRead + Unpin,
    mut found: impl AsyncBufRead + Unpin,
) -> laravel::Result<Option<String>> {
    let (mut one, mut other, mut line, mut place) = (Vec::new(), Vec::new(), 0_u64, String::new());
    loop {
        one.clear();
        other.clear();
        let (first, second) = tokio::join!(
            expected.read_until(b'\n', &mut one),
            found.read_until(b'\n', &mut other)
        );
        if first? == 0 && second? == 0 {
            return Ok(None);
        }
        line += 1;
        if one != other {
            return Ok(Some(format!("line {line} is different, after `{place}`")));
        }
        if one.starts_with(b"-- ") {
            place = String::from_utf8_lossy(&one).trim_end().chars().take(200).collect();
        }
    }
}

/// `search_path` and `temp_tablespaces` are lists of names. All others are one value.
fn setting_value(name: &str, value: &str) -> String {
    let literal = |value: &str| match value.contains('\\') {
        true => format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''")),
        false => format!("'{}'", value.replace('\'', "''")),
    };
    if !["search_path", "temp_tablespaces"].contains(&name) {
        return literal(value);
    }
    let mut names = vec![String::new()];
    let (mut quoted, mut letters) = (false, value.chars().peekable());
    while let Some(letter) = letters.next() {
        let last = names.len() - 1;
        match letter {
            '"' if quoted && letters.peek() == Some(&'"') => {
                letters.next();
                names[last].push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => names.push(String::new()),
            ' ' if !quoted => {}
            _ => names[last].push(letter),
        }
    }

    names.iter().map(|name| literal(name)).collect::<Vec<_>>().join(", ")
}

/// `pg_restore` only takes a list from a file. It has names of tables, but nothing that is in them.
struct ListFile(PathBuf);

impl ListFile {
    fn new(entries: &str) -> laravel::Result<Self> {
        let path = std::env::temp_dir().join(format!("stacship-{}.list", str::uuid7()));
        let mut file: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let list = Self(path);
        file.write_all(entries.as_bytes())?;

        Ok(list)
    }

    fn argument(&self) -> String {
        format!("--use-list={}", self.0.display())
    }
}

impl Drop for ListFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "p_a_owner";

    #[test]
    fn every_entry_has_someone_who_restores_it() {
        let ours = "\
10; 1259 1 TABLE auth users postgres
9; 0 1 TABLE DATA auth identities postgres
11; 0 1 TABLE DATA auth users postgres
12; 0 1 TABLE DATA auth sessions postgres
13; 0 1 TABLE DATA storage files p_a_owner
14; 1259 1 TABLE storage files p_a_owner
15; 3256 1 POLICY storage files own photos p_a_owner
16; 0 0 ACL storage TABLE files p_a_owner
17; 0 0 ACL storage FUNCTION keep_files() postgres
18; 2620 1 TRIGGER storage files stacship_file_deleted p_a_owner
19; 2620 1 TRIGGER storage files stacship_live_insert p_a_owner
20; 0 0 SEQUENCE SET stacship_work outbox_place_seq postgres
21; 0 0 COMMENT storage POLICY own photos ON files p_a_owner
";
        let theirs = "\
30; 2615 1 SCHEMA - public p_a_owner
31; 2615 1 SCHEMA - auth postgres
32; 0 0 ACL - SCHEMA storage postgres
33; 3466 1 EVENT TRIGGER - keep_files postgres
34; 2615 1 SCHEMA - stacship p_a_owner
35; 1255 1 FUNCTION stacship start(text, jsonb) postgres
36; 1259 1 TABLE stacship files p_a_owner
37; 2615 1 SCHEMA - auth x p_a_owner
38; 1259 1 TABLE auth x notes p_a_owner
39; 1259 1 TABLE AB auth p_a_owner
40; 0 0 COMMENT - SCHEMA public p_a_owner
41; 0 0 ACL pg_catalog FUNCTION pg_logical_emit_message(boolean) postgres
";
        let numbers = |list: &str| -> Vec<u64> {
            list.lines()
                .map(|line| line.split(';').next().unwrap().parse().unwrap())
                .collect()
        };
        let contents = Contents::cut(&format!(";\n; a comment\n{ours}{theirs}"), ours, OWNER);
        assert!(contents.start_is_ours);
        assert_eq!(
            (numbers(&contents.users), numbers(&contents.identities)),
            (vec![11], vec![9])
        );
        assert_eq!(numbers(&contents.files), [13]);
        assert_eq!(numbers(&contents.theirs), [15, 16, 19, 21, 36, 37, 38, 39, 40]);
        assert!(!numbers(&contents.compared).contains(&12) && !numbers(&contents.compared).contains(&20));
        assert!(numbers(&contents.compared).contains(&10));

        // Replaced by the customer...
        let replaced = theirs.replace("start(text, jsonb) postgres", "start(text, jsonb) p_a_owner");
        let contents = Contents::cut(&replaced, "", OWNER);
        assert!(!contents.start_is_ours);
        assert_eq!(numbers(&contents.theirs), [34, 35, 36, 37, 38, 39, 40]);
    }

    #[test]
    fn settings_are_written_as_they_were() {
        assert_eq!(setting_value("statement_timeout", "7s"), "'7s'");
        assert_eq!(setting_value("a.b", r"it's \ here"), r"E'it''s \\ here'");
        assert_eq!(
            setting_value("search_path", r#""$user", public, "odd "", name""#),
            r#"'$user', 'public', 'odd ", name'"#
        );
    }
}
