//! Shows answers to people. Programs ask for JSON.

use std::fmt::Write;

use serde_json::Value;

use crate::runs::{self, State};

pub fn init(answer: &Value) -> String {
    let project = &answer["project"];
    let verb = if answer["created"] == true {
        "Created"
    } else {
        "Connected to"
    };
    let mut text = format!("{verb} {} ({}).\n", show(&project["name"]), show(&project["reference"]));
    list(&mut text, "Wrote", &answer["files"]);
    list(&mut text, "Look at", &answer["notes"]);
    text += "\nNext: add a table in migrations/0001_….sql, then run `stacship deploy --plan`.\n";

    text
}

pub fn deploy(answer: &Value) -> String {
    let plan = &answer["plan"];
    if plan["files"].as_array().is_none_or(Vec::is_empty) {
        let mut text = warnings(answer);
        list(&mut text, "Notes", &plan["notes"]);

        return text + "Up to date. There is nothing to deploy.\n";
    }

    let mut text = warnings(answer);
    list(&mut text, "Files", &plan["files"]);
    list(&mut text, "Changes", &plan["changes"]);
    list(&mut text, "Needs approval", &plan["needs_approval"]);
    list(&mut text, "Notes", &plan["notes"]);
    text += &match answer["status"].as_str() {
        Some("applied") => "\nApplied.\n".to_owned(),
        Some("waiting") => format!(
            "\nNothing was changed yet. An owner or admin has to approve this: {}\n",
            show(&answer["review_url"])
        ),
        _ => "\nThis was only a plan. Nothing was changed.\n".to_owned(),
    };

    text
}

fn warnings(answer: &Value) -> String {
    let warnings = answer["warnings"].as_array().into_iter().flatten();

    warnings
        .filter_map(Value::as_str)
        .fold(String::new(), |mut text, warning| {
            let _ = writeln!(text, "{warning}\n");
            text
        })
}

pub fn agents(answer: &Value) -> String {
    let items = |name: &str| answer[name].as_array().map_or(&[][..], Vec::as_slice);
    let mut text = if items("agents").is_empty() {
        "This project has no active agents.\n".to_owned()
    } else {
        let rows: Vec<Vec<String>> = items("agents")
            .iter()
            .map(|agent| {
                let starts = if agent["public"] == true {
                    "any key"
                } else if agent["signed_in"] == true {
                    "signed-in users"
                } else {
                    "secret keys"
                };
                let access = if agent["skips_policies"] == true {
                    ", skips policies"
                } else {
                    ""
                };
                let description = show(&agent["description"]);
                vec![
                    show(&agent["name"]),
                    format!("{starts}{access}"),
                    description.lines().next().unwrap_or_default().to_owned(),
                ]
            })
            .collect();
        table(&["agent", "started with", "description"].map(String::from), &rows)
    };
    if !items("versions").is_empty() {
        let rows: Vec<Vec<String>> = items("versions")
            .iter()
            .map(|version| {
                let mark = if version["number"] == answer["version"] {
                    " (active)"
                } else {
                    ""
                };
                let names: Vec<_> = version["agents"].as_array().into_iter().flatten().map(show).collect();
                vec![
                    format!("{}{mark}", version["number"]),
                    show(&version["deployed_at"]),
                    names.join(" "),
                ]
            })
            .collect();
        text += "\n";
        text += &table(&["version", "deployed", "agents"].map(String::from), &rows);
    }

    text
}

pub fn rolled_back(answer: &Value) -> String {
    let mut text = format!("Version {} is active.\n", answer["version"]);
    list(&mut text, "Changes", &answer["plan"]["changes"]);
    list(&mut text, "Notes", &answer["plan"]["notes"]);

    text
}

pub fn built(answer: &Value) -> String {
    let mut text = warnings(answer);
    list(&mut text, "Compiled", &answer["agents"]);
    let size = answer["size"].as_u64().unwrap_or_default().div_ceil(1000);
    let _ = writeln!(text, "{} has {size} KB.", show(&answer["file"]));

    text
}

pub fn keys(answer: &Value) -> String {
    let keys = answer["keys"].as_array().map_or(&[][..], Vec::as_slice);
    if keys.is_empty() {
        return "This project has no keys.\n".into();
    }
    let rows: Vec<Vec<String>> = keys
        .iter()
        .map(|key| {
            let scopes = key["scopes"].as_array().map_or(&[][..], Vec::as_slice);
            vec![
                show(&key["id"]),
                show(&key["name"]),
                format!("{} …{}", show(&key["kind"]), show(&key["ending"])),
                scopes.iter().map(show).collect::<Vec<_>>().join(" "),
                match &key["expires_at"] {
                    Value::Null => "never".into(),
                    date => show(date),
                },
            ]
        })
        .collect();

    table(&["id", "name", "key", "scopes", "expires"].map(String::from), &rows)
}

pub fn users(answer: &Value) -> String {
    let users = items(&answer["users"]);
    if users.is_empty() {
        return "Nobody found.\n".into();
    }
    let rows: Vec<Vec<String>> = users
        .iter()
        .map(|user| {
            vec![
                show(&user["id"]),
                show(&user["email"]),
                show(&user["role"]),
                signs_in_with(user),
                moment(&user["created_at"]),
            ]
        })
        .collect();
    let mut text = table(
        &["id", "email", "role", "signs in with", "joined"].map(String::from),
        &rows,
    );
    if let Some(total) = answer["total"].as_u64().filter(|total| *total > users.len() as u64) {
        let _ = writeln!(text, "{} of {total} users.", users.len());
    }

    text
}

fn signs_in_with(user: &Value) -> String {
    if user["blocked"] == true {
        return "blocked".into();
    }
    let password = (user["has_password"] == true).then(|| "password".to_owned());
    let ways: Vec<_> = password
        .into_iter()
        .chain(items(&user["providers"]).iter().map(show))
        .collect();

    if ways.is_empty() {
        "nothing yet".into()
    } else {
        ways.join(", ")
    }
}

pub fn user(user: &Value) -> String {
    let mut text = format!(
        "{}\n  id: {}\n  role: {}\n  signs in with: {}\n  joined: {}\n",
        show(&user["email"]),
        show(&user["id"]),
        show(&user["role"]),
        signs_in_with(user),
        moment(&user["created_at"])
    );
    if let Some(place) = user["password"].as_str() {
        let _ = writeln!(text, "Their password is {place}.");
    }
    if let Some(note) = user["note"].as_str() {
        let _ = writeln!(text, "{note}");
    }

    text
}

pub fn sign_in_settings(settings: &Value) -> String {
    let mut text = format!(
        "Sign-up: {}\nName in emails: {}\nEmails come from: {}\nPublic keys: {}\n",
        if settings["sign_up"] == true { "open" } else { "closed" },
        show(&settings["name"]),
        match &settings["sender"] {
            Value::Null => "StacShip's address, for testing".into(),
            sender => show(sender),
        },
        show(&settings["public_keys_url"])
    );
    for provider in items(&settings["providers"]) {
        let ids: Vec<_> = items(&provider["client_ids"]).iter().map(show).collect();
        let _ = writeln!(
            text,
            "{}: {}\n  must know, for websites: {}",
            show(&provider["name"]),
            ids.join(", "),
            show(&provider["callback_url"])
        );
    }
    list(&mut text, "People may come back to", &settings["redirect_urls"]);
    let issuers = items(&settings["issuers"]).iter().map(|issuer| issuer["url"].clone());
    list(&mut text, "Also accepts tokens of", &issuers.collect());
    list(&mut text, "Not working yet", &settings["notes"]);
    text += "\nChange this in [auth] of stacship.toml, then run `stacship deploy`.\n";

    text
}

pub fn buckets(answer: &Value) -> String {
    let space = format!("{} of {} used.\n", bytes(&answer["used"]), bytes(&answer["limit"]));
    let buckets = items(&answer["buckets"]);
    if buckets.is_empty() {
        return format!("This project has no buckets. Add one to [buckets] of stacship.toml. {space}");
    }
    let rows: Vec<Vec<String>> = buckets
        .iter()
        .map(|bucket| {
            let types: Vec<_> = items(&bucket["types"]).iter().map(show).collect();
            vec![
                show(&bucket["name"]),
                show(&bucket["files"]),
                bytes(&bucket["size"]),
                bytes(&bucket["max_size"]),
                if types.is_empty() {
                    "any".into()
                } else {
                    types.join(", ")
                },
                match (bucket["removed"] == true, bucket["public"] == true) {
                    (true, _) => "removed, takes no new files".into(),
                    (_, true) => "public".into(),
                    _ => "private".into(),
                },
            ]
        })
        .collect();

    table(
        &["bucket", "files", "size", "largest file", "types", ""].map(String::from),
        &rows,
    ) + "\n"
        + &space
}

pub fn files(answer: &Value) -> String {
    let files = items(&answer["files"]);
    if files.is_empty() {
        return "No files here.\n".into();
    }
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|file| {
            vec![
                show(&file["path"]),
                bytes(&file["size"]),
                show(&file["type"]),
                match &file["owner"] {
                    Value::Null => String::new(),
                    owner => show(owner),
                },
                moment(&file["updated_at"]),
            ]
        })
        .collect();
    let mut text = table(&["path", "size", "type", "owner", "saved"].map(String::from), &rows);
    if !answer["next"].is_null() {
        let _ = writeln!(
            text,
            "There are more. Continue with --after '{}'.",
            show(&answer["next"])
        );
    }

    text
}

pub fn file(file: &Value) -> String {
    let mut text = format!(
        "{}/{}\n  id: {}\n  size: {}\n  type: {}\n  saved: {}\n",
        show(&file["bucket"]),
        show(&file["path"]),
        show(&file["id"]),
        bytes(&file["size"]),
        show(&file["type"]),
        moment(&file["updated_at"])
    );
    if !file["owner"].is_null() {
        let _ = writeln!(text, "  owner: {}", show(&file["owner"]));
    }
    if !file["url"].is_null() {
        let until = match &file["url_expires_at"] {
            Value::Null => String::new(),
            time => format!(" until {}", moment(time)),
        };
        let _ = writeln!(text, "Read it at{until}:\n{}", show(&file["url"]));
    }

    text
}

/// Such as `1.2 MB`.
fn bytes(value: &Value) -> String {
    let bytes = value.as_u64().unwrap_or_default();
    let (unit, name) = match bytes {
        1_000_000_000.. => (1_000_000_000, "GB"),
        1_000_000.. => (1_000_000, "MB"),
        1000.. => (1000, "KB"),
        _ => return format!("{bytes} bytes"),
    };
    match (bytes / unit, bytes % unit * 10 / unit) {
        (whole, 0) => format!("{whole} {name}"),
        (whole, tenth) => format!("{whole}.{tenth} {name}"),
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

pub fn secrets(answer: &Value) -> String {
    let secrets = answer["secrets"].as_array().map_or(&[][..], Vec::as_slice);
    if secrets.is_empty() {
        return "This project has no secrets.\n".into();
    }
    let rows: Vec<Vec<String>> = secrets
        .iter()
        .map(|secret| vec![show(&secret["name"]), sent_to(secret), show(&secret["updated_at"])])
        .collect();

    table(&["name", "sent to", "saved"].map(String::from), &rows)
}

pub fn usage(answer: &Value) -> String {
    let plan = match (answer["plan"].as_str(), answer["until"].as_str()) {
        (Some(plan), until) => {
            let until = until.map(|day| format!(" until {day}")).unwrap_or_default();
            format!(
                "The team has the {}{} plan{until}.\n\n",
                plan[..1].to_uppercase(),
                &plan[1..]
            )
        }
        (None, _) => String::new(),
    };
    let row = |name: &str, used: &Value, format: fn(&Value) -> String| {
        let (limit, percent) = match &used["limit"] {
            Value::Null => ("no limit".into(), String::new()),
            limit => (format(limit), format!("{}%", show(&used["percent"]))),
        };
        vec![name.to_owned(), format(&used["used"]), limit, percent]
    };
    let requests = &answer["requests"];
    let models = &answer["models"];
    let dollars = |amount: &Value| format!("${:.2}", amount.as_f64().unwrap_or_default());
    let rows = [
        row("database", &answer["database"], bytes),
        row("files", &answer["files"], bytes),
        row("agents computing this month", &answer["computing"], seconds),
        vec![
            "requests this month".into(),
            show(&requests["this_month"]),
            match &requests["limit_a_second"] {
                Value::Null => "no limit".into(),
                limit => format!("{} a second", show(limit)),
            },
            String::new(),
        ],
        vec![
            "models this month".into(),
            dollars(&models["cost"]),
            match &models["limit"] {
                Value::Null => "no limit".into(),
                limit => dollars(limit),
            },
            String::new(),
        ],
        vec![
            "emails to users this month".into(),
            show(&answer["emails"]),
            String::new(),
            String::new(),
        ],
    ];
    let mut text = plan + &table(&["", "used", "limit", ""].map(String::from), &rows);
    if requests["refused"].as_i64().unwrap_or_default() > 0 {
        let _ = writeln!(
            text,
            "\n{} requests this month got the error `rate_limited`, because there were too many in one second.",
            show(&requests["refused"])
        );
    }

    text
}

/// Such as `48 min` or `1 h 20 min`.
fn seconds(value: &Value) -> String {
    let seconds = value.as_u64().unwrap_or_default();
    match (seconds / 3600, seconds % 3600 / 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, 0) => format!("{minutes} min"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, 0, _) => format!("{hours} h"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

pub fn activity(answer: &Value) -> String {
    let entries = items(&answer["entries"]);
    let Some(last) = entries.last() else {
        return "Nothing has been changed.\n".into();
    };
    let mut text = String::new();
    for entry in entries {
        let actor = &entry["actor"];
        let who = match (actor["kind"].as_str(), &actor["via"]) {
            (Some("key"), Value::String(_)) => format!("the key {} (…{})", show(&actor["name"]), show(&actor["via"])),
            (Some("person"), Value::String(_)) => format!("{} with the command line", show(&actor["name"])),
            _ => show(&actor["name"]),
        };
        let place = match &entry["ip"] {
            Value::Null => String::new(),
            address => format!(" from {}", show(address)),
        };
        let project = match &entry["project"]["name"] {
            Value::Null => String::new(),
            name => format!(" [{}]", show(name)),
        };
        let _ = writeln!(
            text,
            "{}  {}{project}\n    by {who}{place}",
            moment(&entry["created_at"]),
            show(&entry["summary"]),
        );
    }
    if answer["has_more"] == true {
        let _ = writeln!(text, "There are older ones: --before {}", show(&last["id"]));
    }

    text
}

pub fn backups(answer: &Value) -> String {
    if answer["available"] == false {
        return "This server has no storage for backups.\n".into();
    }
    let backups = items(&answer["backups"]);
    if backups.is_empty() {
        return "There is no backup yet. The first one is made within an hour.\n".into();
    }
    let rows: Vec<_> = backups
        .iter()
        .map(|backup| {
            vec![
                show(&backup["id"]),
                moment(&backup["taken_at"]),
                bytes(&backup["database_size"]),
                if backup["why"] == "before_restore" {
                    "before a restore".into()
                } else {
                    String::new()
                },
            ]
        })
        .collect();
    let mut text = table(
        &["id".into(), "state of".into(), "database".into(), String::new()],
        &rows,
    );
    let _ = writeln!(
        text,
        "\nThe database is copied once a day, when something changed. You can go back {} days.",
        show(&answer["days"])
    );
    for restore in items(&answer["restores"]).iter().take(5) {
        text.push('\n');
        text.push_str(&self::restore(restore));
    }

    text
}

pub fn restore(answer: &Value) -> String {
    let (taken, by) = (moment(&answer["backup_taken_at"]), show(&answer["requested_by"]));
    match answer["status"].as_str() {
        Some("done") => {
            let mut text = format!(
                "Restored the state of {taken}, by {by} at {}.\n",
                moment(&answer["finished_at"])
            );
            if let Some(missing) = answer["missing_files"].as_i64().filter(|missing| *missing > 0) {
                let _ = writeln!(
                    text,
                    "{missing} files that it knows were deleted since, and are missing."
                );
            }
            if !answer["before_id"].is_null() {
                let _ = writeln!(
                    text,
                    "To undo it: stacship backups restore {}",
                    show(&answer["before_id"])
                );
            }
            text
        }
        Some("failed") => format!(
            "Couldn't restore the state of {taken}, and nothing was changed. {}\n",
            show(&answer["problem"])
        ),
        _ => format!("Restoring the state of {taken} goes on. `stacship backups` shows how it's doing.\n"),
    }
}

pub fn new_secret(answer: &Value) -> String {
    let mut text = format!(
        "Saved {}. {}. Nobody can read it again.\n",
        show(&answer["name"]),
        match answer["webhook"].as_bool() {
            Some(true) => "It only checks what webhooks receive, and is never sent".into(),
            _ => format!("Sent only to {}", sent_to(answer)),
        }
    );
    if let Some(note) = answer["note"].as_str() {
        let _ = writeln!(text, "{note}");
    }

    text
}

fn sent_to(secret: &Value) -> String {
    match &secret["host"] {
        Value::Null if secret["webhook"] == true => "nobody, for webhooks".into(),
        Value::Null => match secret["name"].as_str() {
            Some("SMTP_URL") => "your mail server, for the app's emails".into(),
            Some("RESEND_API_KEY") => "Resend, for the app's emails".into(),
            Some("GOOGLE_CLIENT_SECRET") => "Google, to sign people in".into(),
            // The key itself never leaves...
            Some("APPLE_PRIVATE_KEY") => "Apple, as a signature".into(),
            _ => "the model's provider".into(),
        },
        host => show(host),
    }
}

pub fn new_key(answer: &Value) -> String {
    let mut text = format!("{}\n", show(&answer["key"]));
    if let Some(note) = answer["note"].as_str() {
        let _ = writeln!(text, "{note}");
    }

    text
}

pub fn job_secret(answer: &Value) -> String {
    let mut text = format!("{}\n", show(&answer["secret"]));
    if let Some(until) = answer["old_works_until"].as_str() {
        let _ = writeln!(
            text,
            "The old one also works until {until}. Give your server the new one before."
        );
    }
    if let Some(note) = answer["note"].as_str() {
        let _ = writeln!(text, "{note}");
    }

    text
}

pub fn jobs(answer: &Value) -> String {
    let jobs = items(&answer["jobs"]);
    if jobs.is_empty() {
        return "There are no such jobs.\n".into();
    }
    let rows: Vec<Vec<String>> = jobs
        .iter()
        .map(|job| {
            vec![
                show(&job["id"]),
                show(&job["name"]),
                show(&job["status"]),
                attempts(job),
                started_by(job),
                moment(&job["created_at"]),
            ]
        })
        .collect();
    let columns = ["id", "name", "status", "attempts", "started by", "queued"];
    let mut text = table(&columns.map(String::from), &rows);
    if answer["has_more"] == true
        && let Some(last) = jobs.last()
    {
        let _ = writeln!(text, "There are older ones: --before {}", show(&last["id"]));
    }

    text
}

fn attempts(job: &Value) -> String {
    format!("{} of {}", show(&job["attempts"]), show(&job["max_attempts"]))
}

fn started_by(job: &Value) -> String {
    let started_by = &job["started_by"];

    format!("{} {}", show(&started_by["kind"]), show(&started_by["name"]))
}

/// Everything about one job, and what to do next.
pub fn job(job: &Value) -> String {
    let id = show(&job["id"]);
    let mut text = format!("Job {id} for {}\n", show(&job["name"]));
    let _ = writeln!(text, "Queued {} by {}", moment(&job["created_at"]), started_by(job));
    if let Some(user) = job["user_id"].as_str() {
        let _ = writeln!(text, "For the user {}", plain(user));
    }
    let _ = writeln!(text, "Input: {}", content(&job["input"]));
    for attempt in items(&job["tries"]) {
        let _ = write!(
            text,
            "  attempt {}: {}",
            show(&attempt["attempt"]),
            attempt["outcome"].as_str().map_or("running".into(), plain)
        );
        if attempt["error"].is_string() {
            let _ = write!(text, ", {}", content(&attempt["error"]));
        }
        text.push('\n');
    }
    let _ = match job["status"].as_str() {
        Some("succeeded") if job["run"].is_string() => {
            let run = show(&job["run"]);
            writeln!(text, "It started a run. Watch it with `stacship logs {run} --watch`.")
        }
        Some("succeeded") => writeln!(text, "Done. Result: {}", content(&job["result"])),
        Some("dead") => writeln!(
            text,
            "Dead: all attempts failed. Once the reason is gone, `stacship jobs retry {id}` tries it again."
        ),
        Some("cancelled") => writeln!(text, "Cancelled."),
        Some("queued") => writeln!(
            text,
            "In line, not before {}. `stacship jobs {id} --watch` waits for its end.",
            moment(&job["run_at"])
        ),
        _ => writeln!(text, "Running. `stacship jobs {id} --watch` waits for its end."),
    };

    text
}

pub fn sdk(answer: &Value) -> String {
    let mut text = String::new();
    for sdk in items(&answer["sdks"]) {
        let _ = writeln!(
            text,
            "SDK in {}, with {} tables and views",
            show(&sdk["folder"]),
            answer["tables"]
        );
        for name in items(&sdk["written"]) {
            let _ = writeln!(text, "  written    {}", show(name));
        }
        if sdk["unchanged"] != 0 {
            let _ = writeln!(text, "  unchanged  {} files", sdk["unchanged"]);
        }
    }
    list(&mut text, "Notes", &answer["notes"]);

    text
}

pub fn schedules(answer: &Value) -> String {
    let schedules = items(&answer["schedules"]);
    if schedules.is_empty() {
        return "This project has no schedules. Add one as [schedules.<name>] in stacship.toml.\n".into();
    }
    let rows: Vec<Vec<String>> = schedules
        .iter()
        .map(|schedule| {
            vec![
                show(&schedule["name"]),
                show(&schedule["starts"]),
                format!("{} {}", show(&schedule["cron"]), show(&schedule["timezone"])),
                match schedule["paused_by"].as_str() {
                    Some(person) => format!("paused by {}", plain(person)),
                    None => moment(&schedule["next_at"]),
                },
                match &schedule["last_at"] {
                    Value::Null => "not yet".into(),
                    time => moment(time),
                },
            ]
        })
        .collect();
    let mut text = table(&["name", "starts", "when", "next", "last"].map(String::from), &rows);
    for schedule in schedules {
        if let Some(error) = schedule["last_error"].as_str() {
            let _ = writeln!(
                text,
                "{} started nothing the last time: {}",
                show(&schedule["name"]),
                plain(error)
            );
        }
    }

    text
}

pub fn webhooks(answer: &Value) -> String {
    let webhooks = items(&answer["webhooks"]);
    if webhooks.is_empty() {
        return "This project has no webhooks. Add one as [webhooks.<name>] in stacship.toml.\n".into();
    }
    let mut text = String::new();
    for webhook in webhooks {
        let _ = writeln!(
            text,
            "{} starts {}, checked as {}\n  {}",
            show(&webhook["name"]),
            show(&webhook["starts"]),
            show(&webhook["verify"]),
            show(&webhook["url"])
        );
        for secret in items(&webhook["missing_secrets"]) {
            let secret = show(secret);
            let _ = writeln!(
                text,
                "  refuses everything until its secret is there: `stacship secrets set {secret} --env-file .env --webhook`"
            );
        }
        let _ = match &webhook["last_at"] {
            Value::Null => writeln!(text, "  no event yet"),
            time => writeln!(
                text,
                "  last event {}, job {}",
                moment(time),
                show(&webhook["last_job"])
            ),
        };
        if webhook["refused_at"].is_string() {
            let _ = writeln!(
                text,
                "  last refused {}: {}",
                moment(&webhook["refused_at"]),
                show(&webhook["refused_why"])
            );
        }
    }

    text
}

pub fn sql(answer: &Value) -> String {
    let mut text = String::new();
    for (index, result) in answer["results"].as_array().into_iter().flatten().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let Some(rows) = result["rows"].as_array() else {
            let _ = writeln!(text, "{} rows changed.", result["affected"]);
            continue;
        };
        let cells = |row: &Value| row.as_array().into_iter().flatten().map(show).collect::<Vec<_>>();
        let shown: Vec<_> = rows.iter().map(cells).collect();
        text += &table(&cells(&result["columns"]), &shown);
        let _ = match result["total"].as_u64() {
            Some(total) if total > rows.len() as u64 => writeln!(text, "The first {} of {total} rows.", rows.len()),
            _ => writeln!(text, "{} rows.", rows.len()),
        };
    }

    text
}

pub fn started(run: &Value) -> String {
    format!(
        "Started {}, run {}.\n{}\n",
        show(&run["agent"]),
        show(&run["id"]),
        show(&run["url"])
    )
}

pub fn runs(answer: &Value) -> String {
    let runs = answer["runs"].as_array().map_or(&[][..], Vec::as_slice);
    if runs.is_empty() {
        return "There are no such runs.\n".into();
    }
    let rows: Vec<Vec<String>> = runs
        .iter()
        .map(|run| {
            let ended = match &run["finished_at"] {
                Value::Null => String::new(),
                at => moment(at),
            };
            vec![
                show(&run["id"]),
                show(&run["agent"]),
                show(&run["status"]),
                moment(&run["created_at"]),
                ended,
            ]
        })
        .collect();
    let mut text = table(&["id", "agent", "status", "started", "ended"].map(String::from), &rows);
    if answer["has_more"] == true
        && let Some(last) = runs.last()
    {
        let _ = writeln!(text, "There are older ones: --before {}", show(&last["id"]));
    }

    text
}

/// Everything about one run, for someone who didn't watch it.
pub fn run(run: &Value) -> String {
    let mut text = format!("Run {} of {}\n", show(&run["id"]), show(&run["agent"]));
    let _ = writeln!(
        text,
        "Started {} with {}",
        moment(&run["created_at"]),
        show(&run["key_name"])
    );
    if let Some(user) = run["user_id"].as_str() {
        let _ = writeln!(text, "For the user {user}");
    }
    let _ = writeln!(text, "Input: {}", content(&run["input"]));
    for step in run["steps"].as_array().into_iter().flatten() {
        let _ = write!(
            text,
            "  {} {}: {}",
            show(&step["kind"]),
            show(&step["name"]),
            if rejected(run, &step["name"]) && step["kind"] == "approval" {
                "rejected".into()
            } else {
                show(&step["status"])
            }
        );
        if step["status"] != "completed" && step["error"].is_string() {
            let _ = write!(text, ", {}", content(&step["error"]));
        }
        if step["wake_at"].is_string() {
            let _ = write!(text, " until {}", moment(&step["wake_at"]));
        }
        text.push('\n');
    }

    text + &result(run)
}

fn rejected(run: &Value, name: &Value) -> bool {
    let mut approvals = run["approvals"].as_array().into_iter().flatten();

    approvals.any(|approval| approval["name"] == *name && approval["approved"] == false)
}

/// Whether a run ended because of a person's decision. An agent can also go on after one, and fail later.
fn was_rejected(run: &Value) -> bool {
    let error = run["error"].as_str().unwrap_or_default();
    let mut approvals = run["approvals"].as_array().into_iter().flatten();

    approvals.any(|approval| {
        let name = approval["name"].as_str().unwrap_or_default();
        approval["approved"] == false && error.starts_with(&format!("`{name}` was rejected"))
    })
}

/// Where a run is, for someone who saw what happened in it.
pub fn result(run: &Value) -> String {
    let id = show(&run["id"]);

    match runs::state(run) {
        State::Completed => format!("Completed. Output:\n{}\n", content(&run["output"])),
        State::Failed if run["status"] == "cancelled" => format!("{}.\n", content(&run["error"]).trim_end_matches('.')),
        // The decision stays, so trying again would end the same way...
        State::Failed if was_rejected(run) => format!(
            "Failed: {}\nThe decision counts for this run. To ask again, start a new one.\n",
            content(&run["error"])
        ),
        State::Failed => format!(
            "Failed: {}\nIf the code was wrong, deploy it corrected and start a new run. Otherwise `stacship retry {id}` \
             continues with the step that failed.\n",
            content(&run["error"])
        ),
        State::NeedsPerson => {
            let names: Vec<_> = runs::undecided(run).map(|name| show(&name.into())).collect();
            format!(
                "It waits for a person to decide about {}. An owner or admin does that here:\n{}\n",
                names.join(", "),
                show(&run["url"])
            )
        }
        State::GoesOn => format!(
            "It's {} and goes on by itself. Watch it with `stacship logs {id} --watch`.\n",
            show(&run["status"])
        ),
    }
}

/// Shows a run's events as lines, and a model's text while it comes in.
#[derive(Default)]
pub struct Lines {
    is_writing: bool,
}

impl Lines {
    pub fn add(&mut self, event: &Value) -> String {
        let data = &event["data"];
        if event["kind"] == "text" {
            let text = plain(data["text"].as_str().unwrap_or_default()).replace('\n', "\n  ");
            let start = if self.is_writing { "" } else { "  " };
            self.is_writing = true;
            return format!("{start}{text}");
        }
        let name = show(&data["name"]);
        let line = match event["kind"].as_str().unwrap_or_default() {
            "step_started" if data["try"].as_u64().is_some_and(|number| number > 1) => {
                format!("{name}: started, try {}", data["try"])
            }
            "step_started" => format!("{name}: started"),
            "step_finished" => format!("{name}: done"),
            "step_failed" => format!("{name}: failed, {}", content(&data["error"])),
            "model_answered" => {
                let cost = match data["cost"].as_f64() {
                    Some(cost) => format!("${cost:.4}"),
                    None => "unknown cost".into(),
                };
                let (input, output) = (&data["input_tokens"], &data["output_tokens"]);
                format!("{}: {input} tokens in, {output} out, {cost}", show(&data["model"]))
            }
            "log" => format!("log: {}", content(&data["message"])),
            "sleeping" => format!("sleeps until {}", moment(&data["until"])),
            "approval_asked" => format!("{name}: asks for approval of {}", content(&data["details"])),
            "approval_decided" => {
                let decision = if data["approved"] == true {
                    "approved"
                } else {
                    "rejected"
                };
                let reason = match &data["reason"] {
                    Value::Null => String::new(),
                    reason => format!(", {}", content(reason)),
                };
                format!("{name}: {decision} by {}{reason}", show(&data["by"]))
            }
            "ended" => show(&data["status"]),
            // The status shows in what follows...
            _ => return String::new(),
        };

        format!("{}{}  {line}\n", self.end(), moment(&event["at"]))
    }

    /// Finish the line that a model's text is on.
    pub fn end(&mut self) -> &'static str {
        if std::mem::take(&mut self.is_writing) { "\n" } else { "" }
    }
}

/// A time without parts of a second.
fn moment(value: &Value) -> String {
    let text = show(value);

    match text.split_once('.') {
        Some((seconds, _)) => format!("{seconds}Z"),
        None => text,
    }
}

/// Text as it is, and anything else as JSON.
fn content(value: &Value) -> String {
    match value {
        Value::String(text) => plain(text),
        Value::Null => "null".into(),
        other => plain(&format!("{other:#}")),
    }
}

fn list(text: &mut String, title: &str, items: &Value) {
    let items = items.as_array().map_or(&[][..], Vec::as_slice);
    if !items.is_empty() {
        let _ = writeln!(text, "{title}:");
        for item in items {
            let _ = writeln!(text, "  {}", show(item));
        }
    }
}

fn table(columns: &[String], rows: &[Vec<String>]) -> String {
    let width = |index: usize| {
        let cells = rows.iter().filter_map(|row| row.get(index)).chain(columns.get(index));
        cells.map(|cell| cell.chars().count()).max().unwrap_or(0)
    };
    let widths: Vec<usize> = (0..columns.len()).map(width).collect();
    let line = |cells: &[String]| {
        let cells: Vec<_> = cells
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        cells.join("  ").trim_end().to_owned() + "\n"
    };
    if columns.is_empty() {
        return String::new();
    }
    let rule: Vec<_> = widths.iter().map(|width| "-".repeat(*width)).collect();

    line(columns) + &line(&rule) + &rows.iter().map(|row| line(row)).collect::<String>()
}

/// Text without what a terminal would take as a command. Rows can come from anyone.
fn show(value: &Value) -> String {
    let text = match value {
        Value::Null => "NULL".to_owned(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };

    escape(&text, |character| character.is_control())
}

/// Like [`show`], but it can have several lines.
fn plain(text: &str) -> String {
    escape(text, |character| character.is_control() && character != '\n')
}

fn escape(text: &str, is_refused: impl Fn(char) -> bool) -> String {
    text.chars()
        .flat_map(|character| {
            let escaped = is_refused(character).then(|| character.escape_default());
            let plain = escaped.is_none().then_some(character);
            escaped.into_iter().flatten().chain(plain)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_waiting_deploy_says_where_to_approve_it() {
        let text = deploy(&json!({
            "status": "waiting",
            "plan": {
                "files": ["migrations/2.sql"],
                "changes": [],
                "needs_approval": ["Drops table menus and its rows"],
                "notes": [],
            },
            "review_url": "https://stacship.test/review",
        }));
        assert!(text.contains("Needs approval:\n  Drops table menus"), "{text}");
        assert!(
            text.contains("https://stacship.test/review") && !text.contains("Changes"),
            "{text}"
        );
    }

    #[test]
    fn a_rejected_run_does_not_suggest_trying_again() {
        let mut failed = json!({
            "id": "r", "status": "failed", "error": "`publish` was rejected: wrong prices",
            "steps": [{ "kind": "approval", "name": "publish", "status": "completed" }],
            "approvals": [{ "name": "publish", "approved": false }],
        });
        assert!(!result(&failed).contains("retry"));
        assert!(run(&failed).contains("approval publish: rejected"));

        // It went on after the rejection, and then something else failed...
        failed["error"] = json!("the mail server didn't answer");
        assert!(result(&failed).contains("stacship retry r"));
    }

    #[test]
    fn events_are_lines_and_a_models_text_comes_in_pieces() {
        let mut lines = Lines::default();
        let mut add = |kind: &str, data: Value| {
            lines.add(&json!({ "id": 1, "kind": kind, "data": data, "at": "2026-12-27T10:00:00.123Z" }))
        };
        let shown = [
            add("status", json!({ "status": "running" })),
            add("step_started", json!({ "name": "edit", "try": 2 })),
            add("text", json!({ "text": "Soup\n" })),
            add("text", json!({ "text": "of the \u{1b}day" })),
            add(
                "model_answered",
                json!({ "model": "m", "input_tokens": 3, "output_tokens": 4, "cost": null }),
            ),
            add("log", json!({ "message": "one\ntwo" })),
            add(
                "approval_decided",
                json!({ "name": "publish", "approved": false, "reason": "no", "by": "Ada" }),
            ),
        ];
        let expected = "\
2026-12-27T10:00:00Z  edit: started, try 2
  Soup
  of the \\u{1b}day
2026-12-27T10:00:00Z  m: 3 tokens in, 4 out, unknown cost
2026-12-27T10:00:00Z  log: one
two
2026-12-27T10:00:00Z  publish: rejected by Ada, no
";
        assert_eq!(shown.concat(), expected);
    }

    #[test]
    fn rows_are_a_table_and_cannot_control_the_terminal() {
        let answer = json!({ "results": [
            { "columns": ["id", "title"], "rows": [["1", "Brühe"], ["20", null], ["3", "\u{1b}[2J"]], "total": 300 },
            { "affected": 2 },
        ] });
        let expected = "\
id  title
--  ---------
1   Brühe
20  NULL
3   \\u{1b}[2J
The first 3 of 300 rows.

2 rows changed.
";
        assert_eq!(sql(&answer), expected);
    }
}
