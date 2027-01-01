//! The `stacship` command: signs in, sets up projects, deploys them, and serves the same actions over MCP.

mod actions;
mod agents;
mod credentials;
mod files;
mod folder;
mod jobs;
mod mcp;
mod problem;
mod runs;
mod sdk;
mod server;
mod text;
mod users;

use std::collections::HashMap;
use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

use actions::{Context, Init, NewKey};
use files::{NewFile, Page};
use problem::Problem;
use runs::{Filter, Patience, State};
use sdk::Language;
use serde_json::Value;
use users::{Search, is_user_id};

const USAGE: &str = "\
Usage: stacship <command>

  login [address]              Sign in this computer. A person approves it in the dashboard. The address of a server,
                               such as stacship.example.com, is remembered for folders that don't name one
  logout                       Sign it out
  init                         Create a project for this folder, or connect it to one
    --name <name>                Its name, instead of the folder's
    --team <slug>                Only needed with more than one team
    --project <reference>        Connect to this project instead of creating one
  deploy                       Apply migrations/*.sql, policies/*.sql and the agents in agents/
    --plan                       Only show what would change
  agents                       List the agents and their versions
  agents build                 Compile agents/ on this computer, to check it. This needs Rust
  agents rollback [version]    Go back to an earlier version of the agents. Tables and policies stay
  agents run <name>            Start an active agent
    --input <json>               What it takes, such as '{\"menu_id\": 1}'
    --input-file <file>          Take the input from a file, or from the input with -
    --as public                  With the permissions of a public key, so policies apply
  runs                         List the newest runs
    --agent <name>               Only of this agent
    --status <status>            pending, running, waiting, completed, failed or cancelled
    --before <id>                Only runs that started before this one
    --limit <number>             50 without it
  runs <id>                    Show one: its steps, output and error, and what it waits for
  logs <id>                    Show what happened in a run: steps, logs and the model's text
    --kind <kind>                Only events of one kind, such as log
  cancel <id>                  Stop a run
  retry <id>                   Continue a failed run with the step that failed
  sql <sql>                    Read rows
    --write                      Allow changes to rows
    --as public                  Run it as a public key would, so policies apply. Good for testing them
    --as <user id>               Run it as this signed-in user would. auth.users lists them
    --file <file>                Take the SQL from a file, or from the input with -
  users                        List the people who have an account in the app, the newest first
    --search <text>              Only addresses that contain this
    --limit <number>             50 without it
    --offset <number>            Skip this many
  users <id or email>          Show one
  users settings               Show how people sign in, and what's still missing for it
  users create <email>         Add one without an email. They choose a password with \"forgotten password\"
    --role <role>                What policies read with auth.user_role(), user without it
    --env-file <file>            Give them the password on the line USER_PASSWORD=… of this file, for tests.
                                 It's made up if there is none
  users update <id or email>   Change one
    --role <role>                Works from their next request on
    --block | --unblock          Blocking signs them out everywhere, and keeps everything they have
  users delete <id or email>   Delete one, with the rows that your tables say
  files                        List the buckets and the space that's used
  files <bucket>               List its files
    --prefix <text>              Only paths that start with this
    --after <path>               Only paths after this one
    --limit <number>             100 without it
  files <bucket>/<path>        Show one, with an address that works for 10 minutes
  files upload <file> <bucket>/<path>
    --type <type>                Such as image/png. From the file's name without it
    --replace                    Replace a file that is there
  files download <bucket>/<path> [file]
    --replace                    Replace a file on this computer
  files delete <bucket>/<path> Delete one
  keys                         List the project's keys
  keys create <name>           Create a key
    --public | --secret          For apps and browsers, or for servers
    --scopes <list>              data:read,data:write without it. Also storage:read,
                                 storage:write and agents:run, and for a secret key deploy,
                                 auth:users, jobs:read, jobs:write and jobs:work
    --days <days>                Until when it works, instead of until it's revoked
    --env-file <file>            Write it to this file instead of showing it
  keys revoke <id>             Stop a key at once
  secrets                      List what agents and webhooks use without anyone seeing it. No command shows one again
  secrets set <name>           Save one, such as ANTHROPIC_API_KEY for models, or STRIPE_KEY
    --env-file <file>            The file that has it, on a line like NAME=value
    --host <host>                The only host that agents can send it to. Not for a model's key
    --webhook                    It checks what one of [webhooks] receives, and is never sent
  secrets remove <name>        Remove one
  jobs                         List the newest jobs: work for agents, your server and your workers
    --name <name>                Only of this agent or job
    --status <status>            queued, running, succeeded, dead or cancelled
    --before <id>                Only jobs that were queued before this one
    --limit <number>             50 without it
  jobs <id>                    Show one: its input, result and every attempt
  jobs start <name>            Queue an agent or one of [jobs]
    --input <json>               What it gets. Also --input-file, as with agents run
    --at <time>                  Not before this, such as 2027-03-01T08:00:00Z
    --priority <number>          -100 to 100. Higher ones go first
  jobs cancel <id>             Cancel one that hasn't started
  jobs retry <id>              Try a dead one again
  jobs secret                  Make the secret that signs the jobs StacShip sends to your server
    --env-file <file>            The file to write it to, as STACSHIP_JOB_SECRET
    --at-once                    Stop the old one now. Without it, both work for a day
  schedules                    List what [schedules] starts, and when
  schedules pause <name>       Start nothing until it's resumed, also after a deploy
  schedules resume <name>      Go on with the next time
  webhooks                     List the addresses that services call, and what they last did
  webhooks test <name>         Send an event with a right signature. What it starts really starts
    --event <event>              Such as invoice.paid
    --body <json>                What the service sends, or a small example without it
    --body-file <file>           The same from a file, or from the input with -
  usage                        Show what the project uses next to its limits: database, files, requests, computing, models
  backups                      List the copies of the project's database that can be restored, and what was restored
  backups restore <id>         Put the whole database back to that moment, and wait until it's done. What's there now is
                               kept as a backup for 7 days, so restoring that one undoes it
    --confirm <reference>        The project's reference, to be sure that it's the right one
  activity                     List who changed what in the project. Only for the team's owners and admins
    --team <slug>                Of a whole team, its members included
    --before <id>                Only what happened before this entry
    --limit <number>             50 without it, and 100 at most
  sdk typescript <folder>      Add the SDK and the types of your tables to an app, such as in src/stacship
  sdk dart <folder>            The same for Flutter and Dart, such as in lib/stacship
  sdk                          Update them all, after a deploy that changed tables or a new version of this command
  mcp                          Serve all of this to a coding agent, over MCP

Options for agents run, logs and retry:
  --watch              Show what happens until the run ends
  --timeout <seconds>  Watch no longer than this. Without a terminal, 100 seconds unless it's given, and
                       watching also ends when a person has to decide something

Options for jobs <id>, jobs start, jobs retry and webhooks test:
  --watch              Wait until the job ends. An agent's job ends when its run starts
  --timeout <seconds>  Wait no longer than this. Without a terminal, 100 seconds unless it's given

Options for every command:
  --dir <folder>  The project's folder, instead of the current one or the closest one above it
  --json          Print the answer as JSON, also when it is an error

Environment:
  STACSHIP_KEY      A secret API key to deploy and run SQL with, instead of the one from `stacship init`
  STACSHIP_URL      The StacShip server, instead of the one in stacship.toml
  STACSHIP_CA_FILE  Certificates to trust instead of the public ones, for a server with its own
  STACSHIP_HOME     Where logins and keys are kept, ~/.config/stacship if not set

Exit codes: 0 done, 1 failed, 2 waiting for a person, 3 the watched run or job still goes on";

const WAITING: u8 = 2;
const GOES_ON: u8 = 3;
/// How long programs watch a run. Coding agents stop a command after two minutes and may lose what it said.
const WATCH: Duration = Duration::from_secs(100);
/// How long `login` waits in a terminal. The code stops working then.
const LOGIN: Duration = Duration::from_mins(10);

#[derive(Debug, Default, PartialEq)]
struct Given {
    words: Vec<String>,
    values: HashMap<String, String>,
    flags: Vec<String>,
}

impl Given {
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|given| given == flag)
    }

    fn value(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let first = arguments.first().map(String::as_str);
    if matches!(first, None | Some("help")) || arguments.iter().any(|given| given == "--help" || given == "-h") {
        print(&format!("{USAGE}\n"));
        return ExitCode::SUCCESS;
    }
    if matches!(first, Some("--version" | "-V")) {
        print(&format!("stacship {}\n", env!("CARGO_PKG_VERSION")));
        return ExitCode::SUCCESS;
    }

    let json = arguments.iter().any(|given| given == "--json");
    match run(&arguments, json) {
        Ok(code) => code,
        Err(problem) if json => {
            print(&format!("{:#}\n", problem.json()));
            ExitCode::FAILURE
        }
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String], json: bool) -> Result<ExitCode, Problem> {
    let (command, rest) = arguments
        .split_first()
        .ok_or_else(|| Problem::usage("Give a command."))?;
    let (flags, values): (&[&str], &[&str]) = match command.as_str() {
        "login" | "logout" | "mcp" => (&[], &[]),
        "init" => (&[], &["name", "team", "project"]),
        "deploy" => (&["plan"], &[]),
        "agents" => (&["watch"], &["input", "input-file", "as", "timeout"]),
        "runs" => (&[], &["agent", "status", "before", "limit"]),
        "logs" => (&["watch"], &["kind", "timeout"]),
        "retry" => (&["watch"], &["timeout"]),
        "cancel" => (&[], &[]),
        "secrets" => (&["webhook"], &["env-file", "host"]),
        "sql" => (&["write"], &["file", "as"]),
        "users" => (
            &["block", "unblock"],
            &["search", "limit", "offset", "role", "env-file"],
        ),
        "files" => (&["replace"], &["prefix", "after", "limit", "type"]),
        "keys" => (&["public", "secret"], &["scopes", "days", "env-file"]),
        "jobs" => (
            &["at-once", "watch"],
            &[
                "env-file",
                "name",
                "status",
                "before",
                "limit",
                "input",
                "input-file",
                "at",
                "priority",
                "timeout",
            ],
        ),
        "schedules" | "sdk" | "usage" => (&[], &[]),
        "backups" => (&[], &["confirm"]),
        "activity" => (&[], &["team", "before", "limit"]),
        "webhooks" => (&["watch"], &["event", "body", "body-file", "timeout"]),
        other => return Err(Problem::usage(format!("There is no command `{other}`."))),
    };
    let given = parse(rest, flags, values)?;
    let most_words = match command.as_str() {
        "login" | "sql" | "runs" | "logs" | "cancel" | "retry" => 1,
        "keys" | "agents" | "secrets" | "users" | "jobs" | "schedules" | "webhooks" | "sdk" | "backups" => 2,
        "files" => 3,
        _ => 0,
    };
    if let Some(word) = given.words.get(most_words) {
        return Err(Problem::usage(format!("`{word}` is one word too many.")));
    }
    let dir = match given.value("dir") {
        Some(dir) => dir.into(),
        // A new project may be inside another one, so `init` never takes the folder above...
        None if matches!(command.as_str(), "init" | "mcp") => ".".into(),
        None => folder::closest(Path::new(".")),
    };
    let context = Context::new(dir)?;

    let (answer, text) = match command.as_str() {
        "login" => {
            let context = match given.words.first() {
                Some(address) => context.with_address(address),
                None => context,
            };
            return login(&context, json);
        }
        "logout" => (context.logout()?, "Signed out.\n".to_owned()),
        "init" => {
            let answer = context.init(&Init {
                name: given.value("name"),
                team: given.value("team"),
                project: given.value("project"),
            })?;
            let text = text::init(&answer);
            (answer, text)
        }
        "deploy" => {
            let answer = context.deploy(given.has("plan"), io::stderr().is_terminal() && !json)?;
            let text = text::deploy(&answer);
            (answer, text)
        }
        "agents" => agents(&context, &given, json)?,
        "runs" => runs(&context, &given)?,
        "logs" | "cancel" | "retry" => one_run(&context, command, &given, json)?,
        "sql" => {
            let run_as = given.value("as").unwrap_or_else(|| "secret".into());
            if !["public", "secret"].contains(&run_as.as_str()) && !is_user_id(&run_as) {
                return Err(Problem::usage(format!(
                    "--as is `public`, `secret` or the ID of a user, not `{run_as}`."
                )));
            }
            let answer = context.sql(&sql_of(&given)?, given.has("write"), &run_as)?;
            let text = text::sql(&answer);
            (answer, text)
        }
        "users" => users(&context, &given)?,
        "files" => files(&context, &given)?,
        "keys" => keys(&context, &given)?,
        "secrets" => secrets(&context, &given)?,
        "jobs" => jobs(&context, &given)?,
        "schedules" => schedules(&context, &given)?,
        "webhooks" => webhooks(&context, &given)?,
        "backups" => backups(&context, &given, json)?,
        "usage" => {
            let answer = context.usage()?;
            let text = text::usage(&answer);
            (answer, text)
        }
        "activity" => {
            let answer = context.activity(
                given.value("team").as_deref(),
                given.value("before"),
                number(&given, "limit")?,
            )?;
            let text = text::activity(&answer);
            (answer, text)
        }
        "sdk" => {
            let answer = match &given.words[..] {
                [] => context.update_sdks()?,
                [language, folder] => context.add_sdk(Language::named(language)?, Path::new(folder))?,
                _ => {
                    return Err(Problem::usage(
                        "Say where to as well, such as `stacship sdk typescript src/stacship`.",
                    ));
                }
            };
            let text = text::sdk(&answer);
            (answer, text)
        }
        _ => {
            mcp::serve(&context).map_err(|error| Problem::file(Path::new("the input"), error))?;
            return Ok(ExitCode::SUCCESS);
        }
    };
    if json {
        print(&format!("{answer:#}\n"));
    } else {
        print(&text);
    }

    if given.has("watch") && matches!(command.as_str(), "jobs" | "webhooks") {
        return Ok(match answer["status"].as_str() {
            Some("succeeded") => ExitCode::SUCCESS,
            Some("dead" | "cancelled") => ExitCode::FAILURE,
            _ => ExitCode::from(GOES_ON),
        });
    }
    // A run also waits when it only sleeps...
    let is_run = matches!(command.as_str(), "agents" | "runs" | "logs" | "cancel" | "retry");
    if !is_run {
        return Ok(if answer["status"] == "waiting" {
            ExitCode::from(WAITING)
        } else {
            ExitCode::SUCCESS
        });
    }
    let run = answer.get("run").unwrap_or(&answer);

    Ok(match runs::state(run) {
        _ if !given.has("watch") => ExitCode::SUCCESS,
        State::Completed => ExitCode::SUCCESS,
        State::Failed => ExitCode::FAILURE,
        State::NeedsPerson => ExitCode::from(WAITING),
        State::GoesOn => ExitCode::from(GOES_ON),
    })
}

/// In a terminal, this waits for the person. A coding agent sees output only at the end, so it gets the address at
/// once and calls this again.
fn login(context: &Context, json: bool) -> Result<ExitCode, Problem> {
    let mut answer = context.login()?;
    let is_waiting = |answer: &Value| answer["status"] == "waiting";
    let watched = io::stdout().is_terminal() && !json;

    if is_waiting(&answer) && !json {
        let url = answer["url"].as_str().unwrap_or_default();
        let code = answer["code"].as_str().unwrap_or_default();
        print(&format!("Open {url}\nand approve it if it shows the code {code}\n"));
        if watched {
            open_browser(url);
        }
    }
    let started = Instant::now();
    while watched && is_waiting(&answer) && started.elapsed() < LOGIN {
        thread::sleep(Duration::from_secs(2));
        answer = context.login()?;
    }

    if json {
        print(&format!("{answer:#}\n"));
    } else if is_waiting(&answer) {
        print("\nThen run the same command again to finish.\n");
    } else {
        print(&format!(
            "Signed in to {}.\n",
            answer["server"].as_str().unwrap_or_default()
        ));
    }

    Ok(if is_waiting(&answer) {
        ExitCode::from(WAITING)
    } else {
        ExitCode::SUCCESS
    })
}

fn open_browser(url: &str) {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return;
    }
    let command = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // The address is on the screen as well, so it doesn't matter if this fails...
    let _ = Command::new(command)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn sql_of(given: &Given) -> Result<String, Problem> {
    match (given.words.first(), given.values.get("file").map(String::as_str)) {
        (Some(sql), None) => Ok(sql.clone()),
        (None, Some(file)) => read_text(file),
        _ => Err(Problem::usage(
            "Give the SQL in quotes, such as `stacship sql \"SELECT 1\"`, or use --file.",
        )),
    }
}

/// A file, or the input with `-`.
fn read_text(file: &str) -> Result<String, Problem> {
    if file != "-" {
        return fs::read_to_string(file).map_err(|error| Problem::file(Path::new(file), error));
    }
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| Problem::file(Path::new("the input"), error))?;

    Ok(text)
}

fn agents(context: &Context, given: &Given, json: bool) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);
    let is_run = given.words.first().is_some_and(|word| word == "run");
    if !is_run && (given.has("watch") || given.values.keys().any(|name| name != "dir")) {
        return Err(Problem::usage(
            "--input, --input-file, --as, --watch and --timeout are for `stacship agents run <name>`.",
        ));
    }

    match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            let answer = context.list_agents()?;
            let text = text::agents(&answer);
            Ok((answer, text))
        }
        (Some("build"), None) => {
            let answer = context.build_agents(io::stderr().is_terminal() && !json)?;
            let text = text::built(&answer);
            Ok((answer, text))
        }
        (Some("rollback"), version) => {
            let version = version
                .map(|version| {
                    version.parse().map_err(|_| {
                        Problem::usage(format!("`{version}` isn't a version. `stacship agents` lists them."))
                    })
                })
                .transpose()?;
            let answer = context.roll_back(version)?;
            let text = text::rolled_back(&answer);
            Ok((answer, text))
        }
        (Some("run"), Some(name)) => {
            let as_public = match given.value("as").as_deref() {
                None | Some("secret") => false,
                Some("public") => true,
                Some(other) => return Err(Problem::usage(format!("--as is `public` or `secret`, not `{other}`."))),
            };
            let patience = patience(given, json)?;
            let run = context.start_run(name, input_of(given)?.as_ref(), as_public)?;
            if !given.has("watch") {
                let id = run["id"].as_str().unwrap_or_default();
                let text = format!("{}Watch it with `stacship logs {id} --watch`.\n", text::started(&run));
                return Ok((run, text));
            }
            if !json {
                print(&text::started(&run));
            }
            let run = watch(context, &run, 0, patience, json)?;
            let text = text::result(&run);
            Ok((run, text))
        }
        _ => Err(Problem::usage(
            "Use `stacship agents`, `stacship agents build`, `stacship agents run <name>` or `stacship agents rollback \
             [version]`.",
        )),
    }
}

fn input_of(given: &Given) -> Result<Option<Value>, Problem> {
    json_of(given, "input")
}

/// JSON from the option `name`, or from the file in `<name>-file`.
fn json_of(given: &Given, name: &str) -> Result<Option<Value>, Problem> {
    let text = match (given.value(name), given.value(&format!("{name}-file"))) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err(Problem::usage(format!("Use --{name} or --{name}-file, not both."))),
        (Some(input), None) => input,
        (None, Some(file)) => read_text(&file)?,
    };

    serde_json::from_str(&text).map(Some).map_err(|error| {
        Problem::new(
            "invalid_input",
            format!("The {name} isn't JSON: {error}."),
            format!(
                "Put it in single quotes, such as --{name} '{{\"menu_id\": 1}}'. Text has quotes of its own: --{name} \
                 '\"Ada\"'."
            ),
        )
    })
}

/// People in a terminal watch until the end. Programs need an answer.
fn patience(given: &Given, json: bool) -> Result<Patience, Problem> {
    let has_person = io::stdout().is_terminal() && !json;
    let limit = match given.value("timeout") {
        Some(_) if !given.has("watch") => return Err(Problem::usage("--timeout is only for --watch.")),
        Some(seconds) => match seconds.parse() {
            Ok(seconds @ 1..) => Some(Duration::from_secs(seconds)),
            _ => return Err(Problem::usage(format!("`{seconds}` isn't a number of seconds."))),
        },
        None => (!has_person).then_some(WATCH),
    };

    Ok(Patience {
        limit,
        waits_for_people: has_person,
    })
}

/// Show what happens in `run` after the event `after`. Returns the run as it is then.
fn watch(context: &Context, run: &Value, after: i64, patience: Patience, json: bool) -> Result<Value, Problem> {
    let mut lines = text::Lines::default();
    let run = context.watch_run(run["id"].as_str().unwrap_or_default(), after, patience, &mut |event| {
        if !json {
            print(&lines.add(event));
        }
    });
    if !json {
        print(lines.end());
    }

    run
}

fn runs(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    if let Some(id) = given.words.first() {
        if given.values.keys().any(|name| name != "dir") {
            return Err(Problem::usage(
                "--agent, --status, --before and --limit are for the list of runs.",
            ));
        }
        let run = context.run(id)?;
        let text = text::run(&run);
        return Ok((run, text));
    }
    let limit = number(given, "limit")?;
    let answer = context.list_runs(&Filter {
        agent: given.value("agent"),
        status: given.value("status"),
        before: given.value("before"),
        limit,
    })?;
    let text = text::runs(&answer);

    Ok((answer, text))
}

/// What takes a run's ID.
fn one_run(context: &Context, command: &str, given: &Given, json: bool) -> Result<(Value, String), Problem> {
    let Some(id) = given.words.first() else {
        return Err(Problem::usage(format!(
            "Say which run: `stacship {command} <id>`. `stacship runs` lists them."
        )));
    };
    let patience = patience(given, json)?;

    match command {
        "cancel" => Ok((
            context.cancel_run(id)?,
            "Cancelled. A step that is running finishes first.\n".into(),
        )),
        "retry" => {
            let after = if given.has("watch") { context.last_end(id)? } else { 0 };
            let run = context.retry_run(id)?;
            if !given.has("watch") {
                return Ok((
                    run,
                    format!("It goes on. Watch it with `stacship logs {id} --watch`.\n"),
                ));
            }
            let run = watch(context, &run, after, patience, json)?;
            let text = text::result(&run);
            Ok((run, text))
        }
        _ if given.has("watch") && given.value("kind").is_some() => {
            Err(Problem::usage("Use --kind or --watch, not both."))
        }
        _ if given.has("watch") && !json => {
            let run = watch(context, &serde_json::json!({ "id": id }), 0, patience, json)?;
            let text = text::result(&run);
            Ok((run, text))
        }
        _ => logs(context, id, given, patience),
    }
}

/// All events of a run, after waiting for its end with `--watch`.
fn logs(context: &Context, id: &str, given: &Given, patience: Patience) -> Result<(Value, String), Problem> {
    let run = if given.has("watch") {
        Some(context.watch_run(id, 0, patience, &mut |_| ())?)
    } else {
        None
    };
    let (mut events, mut after) = (Vec::new(), 0);
    loop {
        let mut page = context.events(id, after, given.value("kind").as_deref(), runs::MOST_EVENTS)?;
        if let Some(found) = page["events"].as_array_mut() {
            events.append(found);
        }
        match events.last().and_then(|event| event["id"].as_i64()) {
            Some(last) if page["has_more"] == true => after = last,
            _ => break,
        }
    }

    let events = runs::joined(events);
    let mut lines = text::Lines::default();
    let mut text: String = events.iter().map(|event| lines.add(event)).collect();
    text += lines.end();
    if text.is_empty() {
        text = "Nothing yet.\n".into();
    }
    let mut answer = serde_json::json!({ "events": events, "has_more": false });
    if let Some(run) = run {
        answer["run"] = run;
    }

    Ok((answer, text))
}

fn number(given: &Given, name: &str) -> Result<Option<u32>, Problem> {
    given
        .value(name)
        .map(|value| {
            value
                .parse()
                .map_err(|_| Problem::usage(format!("--{name} is a number, not `{value}`.")))
        })
        .transpose()
}

/// Refuse options that belong to another form of the command, instead of ignoring them.
fn only(given: &Given, options: &[&str]) -> Result<(), Problem> {
    let mut names = given.values.keys().chain(&given.flags).map(String::as_str);

    match names.find(|name| !["dir", "json"].contains(name) && !options.contains(name)) {
        Some(name) => Err(Problem::usage(format!("--{name} isn't for this form of the command."))),
        None => Ok(()),
    }
}

fn users(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);

    match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            only(given, &["search", "limit", "offset"])?;
            let answer = context.list_users(&Search {
                text: given.value("search"),
                limit: number(given, "limit")?,
                offset: number(given, "offset")?,
            })?;
            let text = text::users(&answer);
            Ok((answer, text))
        }
        (Some("settings"), None) => {
            only(given, &[])?;
            let answer = context.sign_in_settings()?;
            let text = text::sign_in_settings(&answer);
            Ok((answer, text))
        }
        (Some("create"), Some(email)) => {
            only(given, &["role", "env-file"])?;
            let answer = context.create_user(
                email,
                given.value("role").as_deref(),
                given.value("env-file").as_deref(),
            )?;
            let text = text::user(&answer);
            Ok((answer, text))
        }
        (Some("update"), Some(who)) => {
            only(given, &["role", "block", "unblock"])?;
            let role = given.value("role");
            let blocked = match (given.has("block"), given.has("unblock")) {
                (true, true) => return Err(Problem::usage("Use --block or --unblock, not both.")),
                (false, false) if role.is_none() => {
                    return Err(Problem::usage(
                        "Say what to change: --role <role>, --block or --unblock.",
                    ));
                }
                (false, false) => None,
                (block, _) => Some(block),
            };
            let answer = context.update_user(who, role.as_deref(), blocked)?;
            let text = text::user(&answer);
            Ok((answer, text))
        }
        (Some("delete"), Some(who)) => {
            only(given, &[])?;
            Ok((context.delete_user(who)?, "Deleted.\n".into()))
        }
        (Some(who), None) if who.contains('@') || is_user_id(who) => {
            only(given, &[])?;
            let answer = context.user(who)?;
            let text = text::user(&answer);
            Ok((answer, text))
        }
        _ => Err(Problem::usage(
            "Use `stacship users`, `stacship users <id or email>`, `stacship users settings`, or `create`, `update` or \
             `delete` with a user.",
        )),
    }
}

fn files(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let words: Vec<_> = given.words.iter().map(String::as_str).collect();
    let place = |place: &str| match files::split(place) {
        (bucket, Some(path)) => Ok((bucket.to_owned(), path.to_owned())),
        _ => Err(Problem::usage(format!(
            "`{place}` needs a bucket and a path, such as `photos/trips/beach.jpg`."
        ))),
    };

    // A bucket can have any of these names, so a word alone is always one...
    match words[..] {
        [] => {
            only(given, &[])?;
            let answer = context.list_buckets()?;
            let text = text::buckets(&answer);
            Ok((answer, text))
        }
        [one] => match files::split(one) {
            (bucket, None) => {
                only(given, &["prefix", "after", "limit"])?;
                let answer = context.list_files(
                    bucket,
                    &Page {
                        prefix: given.value("prefix"),
                        after: given.value("after"),
                        limit: number(given, "limit")?,
                    },
                )?;
                let text = text::files(&answer);
                Ok((answer, text))
            }
            (bucket, Some(path)) => {
                only(given, &[])?;
                let answer = context.file(bucket, path)?;
                let text = text::file(&answer);
                Ok((answer, text))
            }
        },
        ["upload", from, to] => {
            only(given, &["type", "replace"])?;
            let (bucket, path) = place(to)?;
            let answer = context.upload(&NewFile {
                from: Path::new(from),
                bucket: &bucket,
                path: &path,
                kind: given.value("type").as_deref(),
                replace: given.has("replace"),
            })?;
            let text = text::file(&answer);
            Ok((answer, text))
        }
        ["download", from] | ["download", from, _] => {
            only(given, &["replace"])?;
            let (bucket, path) = place(from)?;
            let name = path.rsplit('/').next().unwrap_or_default();
            let to = Path::new(words.get(2).copied().unwrap_or(name));
            let answer = context.download(&bucket, &path, to, given.has("replace"))?;
            Ok((answer, format!("Saved as {}.\n", to.display())))
        }
        ["delete", one] => {
            only(given, &[])?;
            let (bucket, path) = place(one)?;
            Ok((context.delete_file(&bucket, &path)?, "Deleted.\n".into()))
        }
        _ => Err(Problem::usage(
            "Use `stacship files`, `stacship files <bucket>`, `stacship files <bucket>/<path>`, or `upload`, `download` \
             or `delete` with a file.",
        )),
    }
}

fn keys(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);

    match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            let answer = context.list_keys()?;
            let text = text::keys(&answer);
            Ok((answer, text))
        }
        (Some("create"), Some(name)) => {
            let kind = match (given.has("public"), given.has("secret")) {
                (true, false) => "public",
                (false, true) => "secret",
                _ => {
                    return Err(Problem::usage(
                        "Say what the key is for: --public for apps and browsers, --secret for servers.",
                    ));
                }
            };
            let days = match given.value("days") {
                Some(days) => Some(
                    days.parse()
                        .map_err(|_| Problem::usage(format!("`{days}` isn't a number of days.")))?,
                ),
                None => None,
            };
            let scopes = given.value("scopes").unwrap_or_else(|| "data:read,data:write".into());
            let answer = context.create_key(&NewKey {
                name: name.into(),
                kind: kind.into(),
                scopes: scopes.split(',').map(|scope| scope.trim().to_owned()).collect(),
                days,
                env_file: given.value("env-file"),
            })?;
            let text = text::new_key(&answer);
            Ok((answer, text))
        }
        (Some("revoke"), Some(id)) => {
            let id = id
                .parse()
                .map_err(|_| Problem::usage(format!("`{id}` isn't a key's id. `stacship keys` lists them.")))?;
            Ok((context.revoke_key(id)?, "Revoked. It no longer works.\n".into()))
        }
        _ => Err(Problem::usage(
            "Use `stacship keys`, `stacship keys create <name>` or `stacship keys revoke <id>`.",
        )),
    }
}

fn backups(context: &Context, given: &Given, json: bool) -> Result<(Value, String), Problem> {
    match given.words.first().map(String::as_str) {
        None => {
            let answer = context.backups()?;
            let text = text::backups(&answer);
            Ok((answer, text))
        }
        Some("restore") => {
            let id = given.words.get(1).and_then(|id| id.parse().ok()).ok_or_else(|| {
                Problem::usage("Say which one: `stacship backups restore 12`. `stacship backups` lists them.")
            })?;
            let answer = context.restore(
                id,
                given.value("confirm").as_deref(),
                io::stderr().is_terminal() && !json,
            )?;
            let text = text::restore(&answer);
            Ok((answer, text))
        }
        Some(other) => Err(Problem::usage(format!(
            "There is no `backups {other}`. Use `backups` or `backups restore <id>`."
        ))),
    }
}

fn secrets(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);

    match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            let answer = context.list_secrets()?;
            let text = text::secrets(&answer);
            Ok((answer, text))
        }
        (Some("set"), Some(name)) => {
            // Not from the command itself, which the shell's history and coding agents keep...
            let env_file = given.value("env-file").ok_or_else(|| {
                Problem::usage(format!(
                    "Put the secret in a file, then say which: `stacship secrets set {name} --env-file .env`."
                ))
            })?;
            let answer = context.set_secret(name, &env_file, given.value("host").as_deref(), given.has("webhook"))?;
            let text = text::new_secret(&answer);
            Ok((answer, text))
        }
        (Some("remove"), Some(name)) => Ok((
            context.remove_secret(name)?,
            "Removed. Nothing can use it any more.\n".into(),
        )),
        _ => Err(Problem::usage(
            "Use `stacship secrets`, `stacship secrets set <name> --env-file <file>` or `stacship secrets remove <name>`.",
        )),
    }
}

fn jobs(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);

    match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            only(given, &["name", "status", "before", "limit"])?;
            let answer = context.list_jobs(jobs::Filter {
                name: given.value("name"),
                status: given.value("status"),
                before: given.value("before"),
                limit: number(given, "limit")?,
            })?;
            let text = text::jobs(&answer);
            Ok((answer, text))
        }
        (Some("start"), Some(name)) => {
            only(given, &["input", "input-file", "at", "priority", "watch", "timeout"])?;
            let priority = given
                .value("priority")
                .map(|priority| {
                    priority
                        .parse()
                        .map_err(|_| Problem::usage(format!("--priority is a whole number, not `{priority}`.")))
                })
                .transpose()?;
            let job = context.start_job(&jobs::NewJob {
                name: name.into(),
                input: json_of(given, "input")?,
                run_at: given.value("at"),
                priority,
            })?;
            watched_job(context, given, job)
        }
        (Some("cancel"), Some(id)) => {
            only(given, &[])?;
            Ok((context.cancel_job(id)?, "Cancelled.\n".into()))
        }
        (Some("retry"), Some(id)) => {
            only(given, &["watch", "timeout"])?;
            watched_job(context, given, context.retry_job(id)?)
        }
        (Some("secret"), None) => {
            only(given, &["env-file", "at-once"])?;
            let env_file = given.value("env-file").ok_or_else(|| {
                Problem::usage("Say which file it's written to: `stacship jobs secret --env-file .env`.")
            })?;
            let answer = context.replace_job_secret(&env_file, given.has("at-once"))?;
            let text = text::job_secret(&answer);
            Ok((answer, text))
        }
        (Some(id), None) if !["start", "cancel", "retry"].contains(&id) => {
            only(given, &["watch", "timeout"])?;
            watched_job(context, given, context.job(id)?)
        }
        _ => Err(Problem::usage(
            "Use `stacship jobs`, `stacship jobs <id>`, `stacship jobs start <name>`, `stacship jobs cancel <id>`, \
             `stacship jobs retry <id>` or `stacship jobs secret --env-file .env`.",
        )),
    }
}

/// The job as it is, or as it ended with `--watch`.
fn watched_job(context: &Context, given: &Given, job: Value) -> Result<(Value, String), Problem> {
    let limit = patience(given, given.has("json"))?.limit;
    let job = if given.has("watch") {
        context.wait_for_job(job, limit)?
    } else {
        job
    };
    let text = text::job(&job);

    Ok((job, text))
}

fn schedules(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);
    let answer = match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            let answer = context.list_schedules()?;
            let text = text::schedules(&answer);
            return Ok((answer, text));
        }
        (Some("pause"), Some(name)) => context.pause_schedule(name)?,
        (Some("resume"), Some(name)) => context.resume_schedule(name)?,
        _ => {
            return Err(Problem::usage(
                "Use `stacship schedules`, `stacship schedules pause <name>` or `stacship schedules resume <name>`.",
            ));
        }
    };
    let text = text::schedules(&serde_json::json!({ "schedules": [answer] }));

    Ok((answer, text))
}

fn webhooks(context: &Context, given: &Given) -> Result<(Value, String), Problem> {
    let mut words = given.words.iter().map(String::as_str);

    match (words.next(), words.next()) {
        (None | Some("list"), None) => {
            only(given, &[])?;
            let answer = context.list_webhooks()?;
            let text = text::webhooks(&answer);
            Ok((answer, text))
        }
        (Some("test"), Some(name)) => {
            let body = json_of(given, "body")?;
            let job = context.test_webhook(name, given.value("event").as_deref(), body.as_ref())?;
            watched_job(context, given, job)
        }
        _ => Err(Problem::usage(
            "Use `stacship webhooks` or `stacship webhooks test <name>`.",
        )),
    }
}

fn parse(arguments: &[String], flags: &[&str], values: &[&str]) -> Result<Given, Problem> {
    let mut given = Given::default();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let Some(option) = argument.strip_prefix("--") else {
            given.words.push(argument.clone());
            continue;
        };
        let (name, value) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (option, None),
        };
        if name == "dir" || values.contains(&name) {
            let value = value
                .or_else(|| arguments.next().cloned())
                .ok_or_else(|| Problem::usage(format!("--{name} needs a value.")))?;
            given.values.insert(name.into(), value);
        } else if value.is_none() && (name == "json" || flags.contains(&name)) {
            given.flags.push(name.into());
        } else {
            return Err(Problem::usage(format!("There is no option `{argument}` here.")));
        }
    }

    Ok(given)
}

/// Like `print!`, but nothing breaks when whoever reads it stops early, such as `head`.
fn print(text: &str) {
    let _ = io::stdout().write_all(text.as_bytes());
    // A model's text comes without the end of a line...
    let _ = io::stdout().flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_of_another_form_are_refused() {
        let context = Context::new("/nowhere".into()).unwrap();
        let run = |command: &str| {
            let arguments: Vec<_> = command.split(' ').map(String::from).collect();
            run(&[&arguments[..], &["--dir".into(), "/nowhere".into()]].concat(), true).unwrap_err()
        };
        for wrong in [
            "users --role editor",
            "users delete a@b.c --block",
            "users update a@b.c",
            "users update a@b.c --block --unblock",
            "users nobody",
            "files photos --type image/png",
            "files upload a.png photos",
            "files delete photos/a.png more",
            "files photos --limit many",
            "jobs --watch",
            "jobs start",
            "jobs secret",
            "jobs start report --status dead",
            "jobs start report --input {} --input-file a.json",
            "jobs retry",
            "schedules stop daily",
            "webhooks stripe",
            "sdk dart",
            "activity daily",
            "usage today",
            "activity --limit many",
            "sdk swift lib",
        ] {
            assert_eq!(run(wrong).code, "usage", "{wrong}");
        }
        assert!(context.file("photos", "../a").is_err());
    }

    fn parsed(arguments: &[&str]) -> Result<Given, Problem> {
        let arguments: Vec<_> = arguments.iter().map(ToString::to_string).collect();

        parse(&arguments, &["plan"], &["file"])
    }

    #[test]
    fn options_can_come_in_any_order() {
        let given = parsed(&["--plan", "one", "--dir", "shop", "--file=a=b", "--json", "two"]).unwrap();
        assert_eq!(given.words, ["one", "two"]);
        assert!(given.has("plan") && given.has("json"));
        assert_eq!(given.value("dir").as_deref(), Some("shop"));
        assert_eq!(given.value("file").as_deref(), Some("a=b"));

        for wrong in ["--force", "--dir", "--plan=yes", "--scopes"] {
            assert_eq!(parsed(&[wrong]).unwrap_err().code, "usage", "{wrong}");
        }
    }
}
