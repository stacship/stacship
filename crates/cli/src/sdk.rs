//! Writes the SDK and types for the project's tables into an app.

mod dart;
mod typescript;

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::actions::Context;
use crate::folder;
use crate::problem::Problem;

/// How every file starts. Only files that start with it are replaced.
const MARK: &str = "// Written by `stacship sdk`.";
const NOTE: &str =
    "Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.";
/// What is the same in every app. `scripts/sdk-build.sh` makes the ones for TypeScript.
const TYPESCRIPT: [(&str, &str); 2] = [
    ("client.js", include_str!("../../../sdk/typescript/dist/client.js")),
    ("client.d.ts", include_str!("../../../sdk/typescript/dist/client.d.ts")),
];
const DART: [(&str, &str); 10] = [
    ("stacship.dart", include_str!("../../../sdk/dart/lib/stacship.dart")),
    ("api.dart", include_str!("../../../sdk/dart/lib/api.dart")),
    ("table.dart", include_str!("../../../sdk/dart/lib/table.dart")),
    ("src/auth.dart", include_str!("../../../sdk/dart/lib/src/auth.dart")),
    ("src/files.dart", include_str!("../../../sdk/dart/lib/src/files.dart")),
    ("src/http.dart", include_str!("../../../sdk/dart/lib/src/http.dart")),
    ("src/jobs.dart", include_str!("../../../sdk/dart/lib/src/jobs.dart")),
    ("src/live.dart", include_str!("../../../sdk/dart/lib/src/live.dart")),
    ("src/rows.dart", include_str!("../../../sdk/dart/lib/src/rows.dart")),
    ("src/runs.dart", include_str!("../../../sdk/dart/lib/src/runs.dart")),
];
/// What the Dart SDK imports.
const DART_PACKAGES: [&str; 2] = ["http", "crypto"];
/// Folders with copies and packages, where nobody edits an app.
const SKIPPED: [&str; 6] = ["node_modules", "target", "build", "dist", "vendor", "Pods"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Language {
    TypeScript,
    Dart,
}

impl Language {
    pub fn named(name: &str) -> Result<Self, Problem> {
        match name {
            "typescript" => Ok(Self::TypeScript),
            "dart" => Ok(Self::Dart),
            other => Err(Problem::usage(format!(
                "There is no SDK for `{other}`, only for `typescript` and `dart`."
            ))),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::TypeScript => "typescript",
            Self::Dart => "dart",
        }
    }

    /// The file with the project's tables. A folder with one that we wrote has an SDK.
    fn tables_file(self) -> &'static str {
        match self {
            Self::TypeScript => "tables.ts",
            Self::Dart => "tables.dart",
        }
    }

    /// Every file of the SDK as it belongs into an app.
    fn files(self, tables: &[Table]) -> Vec<(&'static str, String)> {
        let (fixed, types) = match self {
            Self::TypeScript => (&TYPESCRIPT[..], typescript::write(tables)),
            Self::Dart => (&DART[..], dart::write(tables)),
        };
        let files = fixed.iter().map(|(name, text)| (*name, self.marked(text)));

        files.chain([(self.tables_file(), self.marked(&types))]).collect()
    }

    /// With the comments at the top that keep people, formatters and linters away.
    fn marked(self, text: &str) -> String {
        let tools = match self {
            _ if text.starts_with(MARK) => return text.into(),
            Self::TypeScript => "/* eslint-disable */",
            Self::Dart => "// dart format off\n// ignore_for_file: type=lint",
        };

        format!("{MARK} {NOTE}\n{tools}\n\n{text}")
    }
}

/// What `GET /tables` says about one.
#[derive(Debug, Deserialize)]
struct Table {
    name: String,
    comment: Option<String>,
    writable: bool,
    primary_key: Vec<String>,
    columns: Vec<Column>,
}

#[derive(Debug, Deserialize)]
struct Column {
    name: String,
    comment: Option<String>,
    #[serde(rename = "type")]
    data_type: String,
    kind: Kind,
    list: bool,
    #[serde(rename = "enum")]
    choices: Option<Choices>,
    nullable: bool,
    has_default: bool,
    read_only: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Text,
    Boolean,
    Integer,
    Bigint,
    Numeric,
    Float,
    Timestamptz,
    Enum,
    Json,
}

#[derive(Debug, Deserialize)]
struct Choices {
    name: String,
    values: Vec<String>,
}

/// The lines of a comment. A single `\r` also ends one in Dart, and what follows would be code.
fn lines_of(comment: Option<&str>) -> Vec<String> {
    let lines = comment.unwrap_or_default().split(['\n', '\r']);

    lines.filter(|line| !line.trim().is_empty()).map(Into::into).collect()
}

fn one_line(name: &str) -> String {
    name.replace(['\n', '\r'], " ")
}

impl Column {
    /// Whether a new row has to have it.
    fn is_required(&self) -> bool {
        !self.nullable && !self.has_default
    }

    /// The type in SQL where the written one doesn't tell it, and what the project says about the column.
    fn about(&self) -> Vec<String> {
        let is_clear =
            matches!(self.data_type.as_str(), "text" | "boolean" | "integer" | "jsonb") || self.kind == Kind::Enum;
        let mut lines = Vec::new();
        if !is_clear {
            lines.push(format!("`{}`", one_line(&self.data_type)));
        }
        lines.extend(lines_of(self.comment.as_deref()));

        lines
    }
}

impl Context {
    /// Write the SDK and the types of the project's tables into a folder of an app, such as `src/stacship`.
    pub fn add_sdk(&self, language: Language, folder: &Path) -> Result<Value, Problem> {
        self.write_sdks(&[(language, folder.into())])
    }

    /// Bring every SDK in the project's folder up to date.
    pub fn update_sdks(&self) -> Result<Value, Problem> {
        let found = find(&self.dir);
        if found.is_empty() {
            return Err(Problem::new(
                "no_sdk",
                "There is no SDK in this project's folder yet.",
                "Say for which language and where to, such as `stacship sdk typescript src/stacship` or \
                 `stacship sdk dart lib/stacship`. For an app outside of this folder, always say it.",
            ));
        }

        self.write_sdks(&found)
    }

    /// The folders whose SDK doesn't fit the tables or this version of the command any more.
    ///
    /// Only a hint after something else that worked, so whatever goes wrong here is no error.
    pub fn old_sdks(&self) -> Vec<String> {
        let found = find(&self.dir);
        if found.is_empty() {
            return Vec::new();
        }
        let Ok(tables) = self.tables() else {
            return Vec::new();
        };
        let is_old = |language: Language, folder: &Path| {
            let mut files = language.files(&tables).into_iter();
            files.any(|(name, text)| fs::read_to_string(folder.join(name)).ok() != Some(text))
        };

        found
            .iter()
            .filter(|(language, folder)| is_old(*language, folder))
            .map(|(_, folder)| self.shown(folder))
            .collect()
    }

    fn tables(&self) -> Result<Vec<Table>, Problem> {
        let answer = self.with_key(|server, key| server.get("/tables", key))?;

        serde_json::from_value(answer["tables"].clone()).map_err(|error| {
            Problem::new(
                "version_mismatch",
                format!("This server describes tables in a way that this version of `stacship` doesn't know: {error}."),
                "Use the version of `stacship` that belongs to the server.",
            )
        })
    }

    fn write_sdks(&self, sdks: &[(Language, PathBuf)]) -> Result<Value, Problem> {
        let tables = self.tables()?;
        let (mut written, mut notes) = (Vec::new(), Vec::new());
        for (language, folder) in sdks {
            let files = language.files(&tables);
            let changed = replace(folder, &files)?;
            written.push(json!({
                "language": language.name(),
                "folder": self.shown(folder),
                "unchanged": files.len() - changed.len(),
                "written": changed,
            }));
            let missing = missing_packages(folder);
            if *language == Language::Dart && !missing.is_empty() {
                notes.push(format!(
                    "The SDK in {} needs packages. Run `dart pub add {}` in the app.",
                    self.shown(folder),
                    missing.join(" ")
                ));
            }
        }

        Ok(json!({ "tables": tables.len(), "sdks": written, "notes": notes }))
    }

    /// A folder as people know it, from the project's folder if it's in there.
    fn shown(&self, folder: &Path) -> String {
        folder.strip_prefix(&self.dir).unwrap_or(folder).display().to_string()
    }
}

/// The folders in `dir` that have an SDK. A project inside this one has its own tables, so it's left out.
fn find(dir: &Path) -> Vec<(Language, PathBuf)> {
    let is_ours = |path: PathBuf| fs::read_to_string(path).is_ok_and(|text| text.starts_with(MARK));
    let mut found: Vec<_> = [Language::TypeScript, Language::Dart]
        .into_iter()
        .filter(|language| is_ours(dir.join(language.tables_file())))
        .map(|language| (language, dir.to_path_buf()))
        .collect();

    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    // Links aren't followed, because they can lead back...
    let mut folders: Vec<PathBuf> = entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            !name.starts_with('.') && !SKIPPED.contains(&name.as_str())
        })
        .map(|entry| entry.path())
        .filter(|folder| !folder.join("stacship.toml").is_file())
        .collect();
    folders.sort();
    for folder in folders {
        found.extend(find(&folder));
    }

    found
}

/// The packages that the app with this folder hasn't in its `pubspec.yaml`.
fn missing_packages(folder: &Path) -> Vec<&'static str> {
    let whole = fs::canonicalize(folder).unwrap_or_else(|_| folder.into());
    let Some(app) = whole.ancestors().find(|above| above.join("pubspec.yaml").is_file()) else {
        return Vec::new();
    };
    let text = fs::read_to_string(app.join("pubspec.yaml")).unwrap_or_default();
    let has = |name: &str| {
        text.lines().any(|line| {
            line.trim_start()
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(':'))
        })
    };

    DART_PACKAGES.into_iter().filter(|name| !has(name)).collect()
}

/// Write the files that are new or different, and return their names. If one of them belongs to someone else, nothing
/// is written.
fn replace(folder: &Path, files: &[(&'static str, String)]) -> Result<Vec<&'static str>, Problem> {
    let mut changed = Vec::new();
    for (name, text) in files {
        let path = folder.join(name);
        match fs::read_to_string(&path) {
            Ok(current) if current == *text => {}
            Ok(current) if !current.starts_with(MARK) => {
                return Err(Problem::new(
                    "file_exists",
                    format!("{} isn't from `stacship sdk`, so nothing was written.", path.display()),
                    "Choose another folder, or move the file away.",
                ));
            }
            Ok(_) => changed.push((*name, text)),
            Err(error) if error.kind() == ErrorKind::NotFound => changed.push((*name, text)),
            Err(error) => return Err(Problem::file(&path, error)),
        }
    }
    for (name, text) in &changed {
        folder::write(&folder.join(name), text)?;
    }

    Ok(changed.into_iter().map(|(name, _)| name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `sdk/example/tables.json` is what a real server says. `scripts/sdk-test.sh` gives the files to the compilers.
    #[test]
    fn the_written_files_are_the_ones_that_compilers_check() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
        let answer: Value = serde_json::from_str(include_str!("../../../sdk/example/tables.json")).unwrap();
        let tables: Vec<Table> = serde_json::from_value(answer["tables"].clone()).unwrap();
        for language in [Language::TypeScript, Language::Dart] {
            let (name, text) = language.files(&tables).pop().unwrap();
            let path = root.join(language.name()).join("test/written").join(name);
            if std::env::var_os("WRITE_SDK_FILES").is_some() {
                fs::write(&path, &text).unwrap();
            }
            assert_eq!(
                fs::read_to_string(&path).unwrap_or_default(),
                text,
                "{name} is old. `scripts/sdk-test.sh --write` writes it."
            );
        }
    }

    #[test]
    fn every_file_of_the_dart_sdk_is_built_in() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/dart/lib");
        let count = |folder: PathBuf| {
            let files = fs::read_dir(folder).unwrap().map(|file| file.unwrap().path());
            files.filter(|path| path.is_file()).count()
        };
        assert_eq!(count(root.clone()) + count(root.join("src")), DART.len());
        for (name, text) in Language::Dart.files(&[]) {
            assert!(text.starts_with(MARK), "{name}");
            assert_eq!(text.matches("ignore_for_file").count(), 1, "{name}");
        }
    }

    #[test]
    fn sdks_are_found_and_only_our_own_files_are_replaced() {
        let shop = std::env::temp_dir().join(format!("stacship-sdks-{}", std::process::id()));
        let write = |language: Language, folder: &str| replace(&shop.join(folder), &language.files(&[]));
        for folder in [
            "web/src/stacship",
            "web/node_modules/stacship",
            ".old/stacship",
            "other/src",
        ] {
            assert_eq!(write(Language::TypeScript, folder).unwrap().len(), 3);
        }
        fs::write(shop.join("other/stacship.toml"), "").unwrap();
        assert_eq!(write(Language::Dart, "app/lib/stacship").unwrap().len(), 11);
        assert_eq!(write(Language::Dart, "app/lib/stacship").unwrap().len(), 0);
        let found = [
            (Language::Dart, shop.join("app/lib/stacship")),
            (Language::TypeScript, shop.join("web/src/stacship")),
        ];
        assert_eq!(find(&shop), found);

        let dart = shop.join("app/lib/stacship");
        assert_eq!(missing_packages(&dart), Vec::<&str>::new());
        fs::write(
            shop.join("app/pubspec.yaml"),
            "dependencies:\n  http_parser: ^4.0.0\n  crypto: ^3.0.3\n",
        )
        .unwrap();
        assert_eq!(missing_packages(&dart), ["http"]);

        // The last one is someone else's, so the others stay away as well...
        fs::remove_file(dart.join("api.dart")).unwrap();
        fs::write(dart.join("tables.dart"), "// mine").unwrap();
        assert_eq!(
            write(Language::Dart, "app/lib/stacship").unwrap_err().code,
            "file_exists"
        );
        assert!(!dart.join("api.dart").exists());
        fs::remove_dir_all(&shop).unwrap();
    }

    /// Otherwise an app that has both can't use either.
    #[test]
    fn a_table_never_gets_the_name_of_something_in_the_dart_sdk() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/dart/lib");
        let files = fs::read_dir(&root)
            .unwrap()
            .chain(fs::read_dir(root.join("src")).unwrap());
        let mut count = 0;
        for path in files.map(|file| file.unwrap().path()).filter(|path| path.is_file()) {
            for line in fs::read_to_string(path).unwrap().lines() {
                let starts = ["final class ", "abstract interface class ", "extension type const "];
                let Some(rest) = starts.iter().find_map(|start| line.strip_prefix(start)) else {
                    continue;
                };
                let name = rest
                    .split(|char: char| !char.is_alphanumeric() && char != '_')
                    .next()
                    .unwrap();
                assert!(
                    name.starts_with('_') || dart::CLASSES.contains(&name),
                    "CLASSES has no {name}"
                );
                count += 1;
            }
        }
        assert!(count > 40);
    }
}
