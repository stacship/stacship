//! The `agents/` folder: a Rust package that is compiled to WebAssembly on this computer.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

use serde_json::{Value, json};
use wasmparser::{Parser, Payload};

use crate::folder::{read, write};
use crate::problem::Problem;

/// The `stacship` crate and what it needs. It isn't published yet, so this command brings it along.
const CRATE: [(&str, &str); 16] = [
    ("stacship/LICENSE", include_str!("../../stacship/LICENSE")),
    ("stacship-macros/LICENSE", include_str!("../../stacship-macros/LICENSE")),
    ("protocol/LICENSE", include_str!("../../protocol/LICENSE")),
    ("stacship/Cargo.toml", include_str!("../../stacship/Cargo.toml")),
    ("stacship/src/ai.rs", include_str!("../../stacship/src/ai.rs")),
    ("stacship/src/db.rs", include_str!("../../stacship/src/db.rs")),
    ("stacship/src/error.rs", include_str!("../../stacship/src/error.rs")),
    ("stacship/src/http.rs", include_str!("../../stacship/src/http.rs")),
    ("stacship/src/jobs.rs", include_str!("../../stacship/src/jobs.rs")),
    ("stacship/src/lib.rs", include_str!("../../stacship/src/lib.rs")),
    ("stacship/src/rt.rs", include_str!("../../stacship/src/rt.rs")),
    ("stacship/src/storage.rs", include_str!("../../stacship/src/storage.rs")),
    (
        "stacship-macros/Cargo.toml",
        include_str!("../../stacship-macros/Cargo.toml"),
    ),
    (
        "stacship-macros/src/lib.rs",
        include_str!("../../stacship-macros/src/lib.rs"),
    ),
    ("protocol/Cargo.toml", include_str!("../../protocol/Cargo.toml")),
    ("protocol/src/lib.rs", include_str!("../../protocol/src/lib.rs")),
];

const PACKAGE: [(&str, &str); 3] = [
    ("Cargo.toml", include_str!("agents/package.toml")),
    ("lib.rs", include_str!("agents/package.rs")),
    (".gitignore", "/target\n"),
];

const TARGET: &str = "wasm32-unknown-unknown";
const ATTRIBUTE: &str = "stacship::agent";
/// What the runtime calls to start an agent, followed by the agent's name.
const EXPORT: &str = "stacship_agent_";
const MAX_SIZE: usize = 10_000_000;
/// Enough for several compiler errors, without filling a coding agent's context.
const MAX_ERRORS: usize = 12_000;
/// Folders that aren't part of the package's code.
const NOT_CODE: [&str; 4] = ["target", "tests", "examples", "benches"];

const INSTALL: &str =
    "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --target wasm32-unknown-unknown";

/// Add `agents/` to a project's folder. Returns what changed, and what a person should look at.
pub fn write_package(dir: &Path) -> Result<(Vec<String>, Vec<String>), Problem> {
    let folder = dir.join("agents");
    let mut changed = Vec::new();
    if !folder.join("Cargo.toml").exists() {
        let is_taken = match fs::read_dir(&folder) {
            Ok(mut entries) => entries.next().is_some(),
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(_) => true,
        };
        if is_taken {
            let note = "agents/ has other files in it, so StacShip's agents weren't set up. Move them and run \
                        `stacship init` again if you want to use agents.";
            return Ok((changed, vec![note.into()]));
        }
        for (name, text) in PACKAGE {
            write(&folder.join(name), text)?;
            changed.push(format!("agents/{name}"));
        }
    }
    if is_ours(&folder)? && write_crate(&folder)? {
        changed.push("agents/.stacship/".into());
    }

    Ok((changed, Vec::new()))
}

/// Bring the crate up to this version. Files that are right stay untouched, or everything would be compiled again.
fn write_crate(folder: &Path) -> Result<bool, Problem> {
    let folder = folder.join(".stacship");
    let mut changed = false;
    for (name, text) in CRATE.into_iter().chain([(".gitignore", "*\n")]) {
        let path = folder.join(name);
        if fs::read_to_string(&path).is_ok_and(|current| current == text) {
            continue;
        }
        write(&path, text)?;
        changed = true;
    }

    Ok(changed)
}

/// Whether the project has any agents to deploy.
pub fn exist(dir: &Path) -> Result<bool, Problem> {
    let folder = dir.join("agents");

    Ok(is_ours(&folder)? && !agent_files(&folder)?.is_empty())
}

/// Another package may only have the same folder name.
fn is_ours(folder: &Path) -> Result<bool, Problem> {
    Ok(read(folder.join("Cargo.toml"))?.contains(".stacship/stacship"))
}

/// Compile the agents and check the file. `watched` shows the compiler's progress.
pub fn build(dir: &Path, watched: bool) -> Result<Value, Problem> {
    let folder = dir.join("agents");
    if !folder.join("Cargo.toml").exists() {
        return Err(Problem::new(
            "no_agents",
            format!("There is no agents/Cargo.toml in {}.", dir.display()),
            "Go to the project's folder, or run `stacship init` to add agents/ to it.",
        ));
    }
    let agent_files = agent_files(&folder)?;
    if agent_files.is_empty() {
        return Err(no_agents());
    }
    write_crate(&folder)?;

    let cargo = find_rust(&folder)?;
    let (file, warnings) = compile(&folder, &cargo, watched)?;
    check_all_used(&folder, &agent_files, &file)?;
    let wasm = fs::read(&file).map_err(|error| Problem::file(&file, error))?;
    let agents = inspect(&wasm)?;

    Ok(json!({
        "status": "built",
        "agents": agents,
        "file": file.strip_prefix(dir).unwrap_or(&file),
        "size": wasm.len(),
        "warnings": warnings,
    }))
}

fn no_agents() -> Problem {
    Problem::new(
        "no_agents",
        "There are no agents in agents/ yet.",
        "Add a file such as agents/menu_editor.rs with a `#[stacship::agent]` function, and `mod menu_editor;` to \
         agents/lib.rs. agents/.stacship/stacship/src/lib.rs has an example.",
    )
}

/// The files that define an agent, whether or not the package uses them.
fn agent_files(folder: &Path) -> Result<Vec<PathBuf>, Problem> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).map_err(|error| Problem::file(folder, error))? {
        let path = entry.map_err(|error| Problem::file(folder, error))?.path();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name.starts_with('.') || NOT_CODE.contains(&name) {
            continue;
        }
        if path.is_dir() {
            found.extend(agent_files(&path)?);
        } else if name.ends_with(".rs") && has_agent(&read(path.clone())?) {
            found.push(path);
        }
    }
    found.sort();

    Ok(found)
}

fn has_agent(source: &str) -> bool {
    source
        .lines()
        .any(|line| line.trim_start().starts_with("#[") && line.contains(ATTRIBUTE))
}

/// The `cargo` of a Rust that can compile to WebAssembly.
fn find_rust(folder: &Path) -> Result<PathBuf, Problem> {
    let program = |name: &str| format!("{name}{}", env::consts::EXE_SUFFIX);
    // A program started by an editor often has a shorter PATH than a terminal...
    let home = env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
        env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(|home| PathBuf::from(home).join(".cargo"))
    });
    let places: Vec<PathBuf> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain(home.map(|home| home.join("bin")))
        .filter(|place| place.join(program("cargo")).is_file())
        .collect();
    let Some(first) = places.first() else {
        return Err(Problem::new(
            "rust_missing",
            "Agents are compiled on this computer, which needs Rust.",
            format!("Install it with `{INSTALL}`, then try again. On Windows, use https://rustup.rs."),
        ));
    };

    for place in &places {
        let answer = Command::new(place.join(program("rustc")))
            .args(["--print", "target-libdir", "--target", TARGET])
            .current_dir(folder)
            .output();
        if let Ok(answer) = answer
            && answer.status.success()
            && Path::new(String::from_utf8_lossy(&answer.stdout).trim()).exists()
        {
            return Ok(place.join(program("cargo")));
        }
    }

    let fix = if places.iter().any(|place| place.join(program("rustup")).is_file()) {
        format!("Run `rustup target add {TARGET}` in agents/, then try again.")
    } else {
        format!("This Rust didn't come from rustup, which can add it. Install that with `{INSTALL}`, then try again.")
    };
    Err(Problem::new(
        "wasm_target_missing",
        format!("The Rust in {} can't compile to WebAssembly yet.", first.display()),
        fix,
    ))
}

/// Run the compiler. Returns the WebAssembly file and the warnings.
fn compile(folder: &Path, cargo: &Path, watched: bool) -> Result<(PathBuf, Vec<String>), Problem> {
    // Cargo starts `rustc`, which must be the one next to it...
    let places = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(
        cargo
            .parent()
            .map(Path::to_path_buf)
            .into_iter()
            .chain(env::split_paths(&places)),
    )
    .unwrap_or(places);
    let mut command = Command::new(cargo);
    command
        .args(["build", "--release", "--target", TARGET, "--message-format", "json"])
        .current_dir(folder)
        .env("PATH", path)
        .stdin(Stdio::null());
    if watched {
        command.stderr(Stdio::inherit());
    } else {
        command.arg("--quiet");
    }
    let output = command.output().map_err(|error| Problem::file(cargo, error))?;

    let (mut errors, mut warnings, mut file) = (Vec::new(), Vec::new(), None);
    let package = folder.join("Cargo.toml");
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if message["reason"] == "compiler-message" {
            let text = message["message"]["rendered"].as_str().unwrap_or_default().trim();
            match message["message"]["level"].as_str() {
                Some("warning") => warnings.push(text.to_owned()),
                Some(level) if level.starts_with("error") => errors.push(text.to_owned()),
                _ => {}
            }
        } else if message["reason"] == "compiler-artifact"
            && message["manifest_path"].as_str().map(Path::new) == Some(&package)
        {
            let files = message["filenames"].as_array().into_iter().flatten();
            file = files
                .filter_map(Value::as_str)
                .find(|name| name.ends_with(".wasm"))
                .map(PathBuf::from)
                .or(file);
        }
    }

    if !output.status.success() {
        return Err(failed(&errors, &String::from_utf8_lossy(&output.stderr)));
    }
    let file = file.ok_or_else(|| {
        Problem::new(
            "no_wasm",
            "agents/Cargo.toml doesn't describe a package that becomes a WebAssembly file.",
            "Add `crate-type = [\"cdylib\"]` to its `[lib]` section.",
        )
    })?;

    Ok((file, warnings))
}

fn failed(errors: &[String], output: &str) -> Problem {
    let (code, message, mut text) = if errors.is_empty() {
        (
            "cargo_failed",
            "Cargo couldn't compile the agents.",
            output.trim().to_owned(),
        )
    } else {
        (
            "compile_failed",
            "The agents don't compile. The files below are in agents/.",
            errors.join("\n\n"),
        )
    };
    if text.len() > MAX_ERRORS {
        text.truncate(text.floor_char_boundary(MAX_ERRORS));
        text += "\n… and more.";
    }
    let fix = if text.contains("linker `") && text.contains("not found") {
        "Install a C compiler, which Rust needs: `xcode-select --install` on a Mac, `apt install build-essential` on \
         Debian or Ubuntu."
    } else if errors.is_empty() {
        "Do what cargo says above. It needs the internet the first time."
    } else {
        "Fix the code, then try again. The documentation of the `stacship` crate is in \
         agents/.stacship/stacship/src/lib.rs."
    };

    Problem::new(code, format!("{message}\n\n{text}\n"), fix)
}

/// An agent in a file that no `mod` names would be missing without a word.
fn check_all_used(folder: &Path, agent_files: &[PathBuf], wasm: &Path) -> Result<(), Problem> {
    let list = wasm.with_extension("d");
    let used = read(list)?;
    for file in agent_files {
        // The list has a backslash in front of spaces...
        if used.contains(&file.to_string_lossy().replace(' ', "\\ ")) {
            continue;
        }
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        let shown = file.strip_prefix(folder).unwrap_or(file).display();
        return Err(Problem::new(
            "agent_left_out",
            format!("agents/{shown} has an agent, but isn't part of the package."),
            format!("Add `mod {name};` to agents/lib.rs, or to the module that the file belongs to."),
        ));
    }

    Ok(())
}

/// The names of the agents in a file that StacShip can run.
fn inspect(wasm: &[u8]) -> Result<Vec<String>, Problem> {
    let broken = |error: &dyn std::fmt::Display| {
        Problem::new(
            "invalid_wasm",
            format!("The compiled file is broken: {error}."),
            "Delete agents/target and try again.",
        )
    };
    let (mut agents, mut imports) = (Vec::new(), Vec::new());
    for part in Parser::new(0).parse_all(wasm) {
        match part.map_err(|error| broken(&error))? {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.map_err(|error| broken(&error))?;
                    imports.push(format!("{}.{}", import.module, import.name));
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export.map_err(|error| broken(&error))?;
                    agents.extend(export.name.strip_prefix(EXPORT).map(String::from));
                }
            }
            _ => {}
        }
    }

    if !imports.is_empty() {
        imports.truncate(5);
        return Err(Problem::new(
            "imports_not_allowed",
            format!(
                "The agents need something from outside that StacShip doesn't have: {}.",
                imports.join(", ")
            ),
            "Remove the crate that needs it, or turn off the feature. It's usually one for the clock, random numbers, \
             files or the network, such as `chrono` with `clock`. Agents reach the outside only through `run`.",
        ));
    }
    if agents.is_empty() {
        return Err(no_agents());
    }
    if wasm.len() > MAX_SIZE {
        return Err(Problem::new(
            "agents_too_large",
            format!(
                "The compiled agents have {:.1} MB, and {} MB is the limit.",
                wasm.len() as f64 / 1e6,
                MAX_SIZE / 1_000_000
            ),
            "Remove large crates and data. `cargo tree` in agents/ shows what the package uses.",
        ));
    }
    agents.sort();

    Ok(agents)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn the_whole_crate_is_brought_along() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = BTreeSet::new();
        for name in ["stacship", "stacship-macros", "protocol"] {
            files.insert(format!("{name}/Cargo.toml"));
            files.insert(format!("{name}/LICENSE"));
            for entry in fs::read_dir(crates.join(name).join("src")).unwrap() {
                let file = entry.unwrap().file_name();
                files.insert(format!("{name}/src/{}", file.to_str().unwrap()));
            }
        }
        assert_eq!(files, CRATE.iter().map(|(name, _)| (*name).to_owned()).collect());
    }

    #[test]
    fn only_an_attribute_makes_an_agent() {
        assert!(has_agent("use a;\n  #[stacship::agent(public)]\nasync fn a() {}"));
        assert!(has_agent("#[ stacship::agent ]"));
        assert!(!has_agent("//! Put `#[stacship::agent]` on a function."));
    }

    #[test]
    fn a_file_that_needs_something_from_outside_is_refused() {
        // (module (import "env" "now" (func)))
        let wasm = [
            &b"\0asm\x01\0\0\0"[..],
            &[1, 4, 1, 0x60, 0, 0],
            &[2, 11, 1, 3, b'e', b'n', b'v', 3, b'n', b'o', b'w', 0, 0],
        ]
        .concat();
        let problem = inspect(&wasm).unwrap_err();
        assert_eq!(problem.code, "imports_not_allowed");
        assert!(problem.message.contains("env.now"));
        assert_eq!(inspect(&wasm[..8]).unwrap_err().code, "no_agents");
        assert_eq!(inspect(b"nothing").unwrap_err().code, "invalid_wasm");
    }
}
