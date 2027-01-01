//! The numbers of [`server_health`](super::server_health) in the text format that Prometheus and many others read. They
//! are measured when someone asks, and name no team or project.

use std::fmt::{Display, Write};

use aws_lc_rs::constant_time;

use super::server_health::{Look, ServerCopy};
use crate::config::server::Server;

/// Whether someone who sends this token may see the numbers. `None` when nobody may.
pub fn may_see(token: Option<&str>) -> Option<bool> {
    let expected = laravel::config().section::<Server>().metrics_token.clone()?;
    if expected.is_empty() {
        return None;
    }

    Some(
        token
            .is_some_and(|token| constant_time::verify_slices_are_equal(token.as_bytes(), expected.as_bytes()).is_ok()),
    )
}

#[derive(Default)]
struct Page(String);

impl Page {
    fn about(&mut self, name: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP stacship_{name} {help}\n# TYPE stacship_{name} gauge");
    }

    fn number(&mut self, name: &str, help: &str, value: impl Display) {
        self.about(name, help);
        let _ = writeln!(self.0, "stacship_{name} {value}");
    }

    /// The same number for several things.
    fn each<T: Display>(&mut self, name: &str, help: &str, label: &str, values: impl IntoIterator<Item = (String, T)>) {
        self.about(name, help);
        for (of, value) in values {
            let _ = writeln!(self.0, "stacship_{name}{{{label}=\"{of}\"}} {value}");
        }
    }
}

pub fn page(look: &Look) -> String {
    let mut page = Page::default();
    page.each(
        "process_up",
        "Whether a process gave a sign of life lately.",
        "process",
        look.beats.iter().map(|(name, _)| {
            let is_late = look.late.iter().any(|late| late.name() == *name);
            ((*name).to_owned(), u8::from(!is_late))
        }),
    );
    let rooms = [("server", look.disk), ("database", look.database_disk)];
    let rooms = || {
        rooms
            .iter()
            .filter_map(|(name, room)| Some(((*name).to_owned(), (*room)?)))
    };
    page.each(
        "disk_bytes",
        "The size of the disk.",
        "disk",
        rooms().map(|(name, room)| (name, room.total)),
    );
    page.each(
        "disk_free_bytes",
        "What is free on the disk.",
        "disk",
        rooms().map(|(name, room)| (name, room.free)),
    );
    if let Some(memory) = look.memory {
        page.number("memory_bytes", "The memory of the server.", memory.total);
        page.number("memory_free_bytes", "Memory that programs can still get.", memory.free);
    }
    if let ServerCopy::Made(age) = look.server_copy {
        page.number(
            "server_copy_age_seconds",
            "Since the last nightly copy of the whole server.",
            age.as_secs(),
        );
    }
    page.number(
        "restart_needed",
        "Whether an update of the system waits for a restart.",
        u8::from(look.needs_restart),
    );
    page.number(
        "database_up",
        "Whether Postgres answers.",
        u8::from(matches!(look.database, Some(Ok(_)))),
    );
    let Some(Ok(database)) = &look.database else {
        return page.0;
    };
    page.number("database_bytes", "All databases together.", database.size);
    page.number("connections", "Connections to Postgres.", database.connections);
    page.number(
        "connections_max",
        "How many Postgres accepts.",
        database.max_connections,
    );
    if let Some(age) = database.archived.filter(|_| database.archives) {
        page.number(
            "archive_age_seconds",
            "Since changes were last sent to the backup. They are only sent when there are any.",
            age,
        );
        page.number(
            "archive_failing",
            "Whether the backup refuses changes.",
            u8::from(database.archive_fails),
        );
    }
    page.number("projects", "Projects, without deleted ones.", database.projects);
    page.number(
        "projects_without_copy",
        "Projects whose daily copy is missing or two days old.",
        database.without_copy,
    );
    page.each(
        "jobs",
        "Customers' jobs that aren't finished.",
        "status",
        [
            ("queued".to_owned(), database.jobs_waiting),
            ("running".to_owned(), database.jobs_running),
        ],
    );
    page.number(
        "runs",
        "Runs of agents and other workflows that aren't finished, also those that wait.",
        database.runs,
    );
    page.each(
        "queue_waiting",
        "Work of StacShip itself that could start now.",
        "queue",
        database.queues.iter().map(|queue| (queue.name.clone(), queue.waiting)),
    );
    page.each(
        "queue_oldest_seconds",
        "How long the first of it has waited.",
        "queue",
        database.queues.iter().map(|queue| (queue.name.clone(), queue.oldest)),
    );
    page.number(
        "failed_work",
        "Work of StacShip itself that failed for good in the last hour.",
        database.failed_work,
    );
    page.number(
        "database_stops",
        "Statements of projects that the watchdog stopped in the last hour.",
        database.stops,
    );

    page.0
}
