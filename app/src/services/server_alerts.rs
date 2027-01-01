//! Tells whoever runs this server what is wrong: by email, and by not calling the outside service.
//!
//! - Something has to be wrong for two minutes, so restarting StacShip tells nobody.
//! - Each problem is told once, and again after a day while it's serious, or else after a week.
//! - What went away and comes back within ten minutes is the same problem.
//!
//! What was told is a file, so that this also works when Postgres doesn't.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use laravel::http::client;
use laravel::mail;
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};

use super::server_health::{self, Look, Problem, Setup};
use crate::config::server::Server;
use crate::edition;
use crate::mail::{ServerProblems, Told};

const FILE: &str = "problems.json";
const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;
/// How long something has to be wrong before anyone hears of it.
const PATIENCE: i64 = 2 * MINUTE;
/// How long it has to be gone before it counts as solved.
const CALM: i64 = 10 * MINUTE;

/// What we know about a problem. All times are seconds since 1970.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Known {
    title: String,
    since: i64,
    seen: i64,
    told: Option<i64>,
}

type State = BTreeMap<String, Known>;

/// What to write, and what to remember once it's written.
#[derive(Debug, Default, PartialEq, Eq)]
struct News {
    problems: Vec<Problem>,
    solved: Vec<String>,
    after: State,
}

fn news(mut state: State, problems: &[Problem], now: i64) -> News {
    let mut news = News::default();
    for problem in problems {
        let known = state.remove(&problem.name);
        let mut known = Known {
            title: problem.title.clone(),
            since: known.as_ref().map_or(now, |known| known.since),
            seen: now,
            told: known.and_then(|known| known.told),
        };
        let again = if problem.is_serious { DAY } else { 7 * DAY };
        let is_due = known.told.is_none_or(|told| now - told >= again);
        if is_due && now - known.since >= PATIENCE {
            known.told = Some(now);
            news.problems.push(problem.clone());
        }
        news.after.insert(problem.name.clone(), known);
    }
    for (name, known) in state {
        if now - known.seen < CALM {
            news.after.insert(name, known);
        } else if known.told.is_some() {
            news.solved.push(known.title);
        }
    }

    news
}

/// Tell what is new. Fails when it has to be told but can't be.
pub async fn tell(problems: &[Problem]) -> laravel::Result<()> {
    let config = laravel::config().section::<Server>().clone();
    let before = read()?;
    let news = news(before.clone(), problems, laravel::now().timestamp().as_second());
    let has_news = !news.problems.is_empty() || !news.solved.is_empty();
    if has_news {
        let to: Vec<&str> = config
            .emails
            .iter()
            .map(|email| email.trim())
            .filter(|email| !email.is_empty())
            .collect();
        if to.is_empty() {
            return Err(laravel::Error::msg(
                "nobody was told, because SERVER_EMAIL is empty. Set it to your address",
            ));
        }
        for address in to {
            // Not through the queue, because its worker may be the problem...
            mail::to(address).send(letter(&news)).await?;
        }
    }
    if news.after != before {
        save(&news.after)?;
    }

    Ok(())
}

fn letter(news: &News) -> ServerProblems {
    let host = laravel::config().app.url.trim_end_matches('/').to_owned();
    let host = host
        .split_once("://")
        .map_or(host.as_str(), |(_, host)| host)
        .to_owned();
    let title = match (news.problems.as_slice(), news.solved.as_slice()) {
        ([], [solved]) => format!("{host}: solved: {solved}"),
        ([], solved) => format!("{host}: {} problems are solved", solved.len()),
        ([problem], _) => format!("{host}: {}", problem.title),
        (problems, _) => format!("{host}: {} problems", problems.len()),
    };

    ServerProblems {
        title,
        host,
        problems: news
            .problems
            .iter()
            .map(|problem| Told {
                title: problem.title.clone(),
                advice: problem.advice.clone(),
            })
            .collect(),
        solved: news.solved.clone(),
    }
}

/// Tell the outside service that this server works and could say everything it had to say. It hears nothing while
/// something serious is wrong, so it writes to you as well.
pub async fn call_outside(problems: &[Problem]) -> laravel::Result<bool> {
    let url = laravel::config().section::<Server>().ping_url.clone();
    let Some(url) = url.filter(|url| !url.is_empty()) else {
        return Ok(false);
    };
    if problems.iter().any(|problem| problem.is_serious) {
        return Ok(false);
    }
    let answer = client::get(url).timeout(10.seconds()).await?;
    if answer.failed() {
        return Err(laravel::Error::msg(format!(
            "the outside service answered with {}. Look at SERVER_PING_URL",
            answer.status()
        )));
    }

    Ok(true)
}

/// Everything that is wrong right now.
pub async fn problems(look: &Look) -> Vec<Problem> {
    let setup = Setup::now();
    let mut problems = look.problems(setup);
    problems.extend(server_health::access_problem());
    if setup.is_public {
        problems.extend(edition::problems());
    }
    if setup.is_public
        && let Some(problem) = server_health::address_problem().await
    {
        problems.insert(0, problem);
    }

    problems
}

fn file() -> PathBuf {
    laravel::config().section::<Server>().state.join(FILE)
}

fn read() -> laravel::Result<State> {
    match fs::read(file()) {
        // Half a file would keep this from ever working again. At worst something is told twice...
        Ok(content) => Ok(serde_json::from_slice(&content).unwrap_or_default()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(State::new()),
        Err(error) => Err(error.into()),
    }
}

fn save(state: &State) -> laravel::Result<()> {
    let (file, new) = (file(), file().with_extension("new"));
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(&new, serde_json::to_vec_pretty(state)?)?;
    fs::rename(new, file)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(name: &str, is_serious: bool) -> Problem {
        Problem {
            name: name.into(),
            title: format!("{name} is bad"),
            advice: String::new(),
            is_serious,
        }
    }

    /// Looks at each minute of `minutes`, and returns when something was told: what, and whether it's solved.
    fn told(minutes: i64, is_there: impl Fn(i64) -> bool, is_serious: bool) -> Vec<(i64, bool)> {
        let (mut state, mut told) = (State::new(), Vec::new());
        for minute in 0..minutes {
            let problems: Vec<_> = is_there(minute)
                .then(|| problem("disk", is_serious))
                .into_iter()
                .collect();
            let news = news(state, &problems, 1_000_000 + minute * MINUTE);
            told.extend(news.problems.iter().map(|_| (minute, false)));
            told.extend(news.solved.iter().map(|_| (minute, true)));
            state = news.after;
        }

        told
    }

    #[test]
    fn a_problem_is_told_once_and_when_it_is_solved() {
        assert_eq!(
            told(500, |minute| (10..100).contains(&minute), true),
            [(12, false), (109, true)]
        );
    }

    #[test]
    fn a_short_trouble_is_told_to_nobody() {
        assert_eq!(told(500, |minute| (10..12).contains(&minute), true), []);
    }

    #[test]
    fn something_that_comes_and_goes_is_one_problem() {
        // There for one minute of five...
        assert_eq!(
            told(300, |minute| minute < 200 && minute % 5 == 0, true),
            [(5, false), (205, true)]
        );
    }

    #[test]
    fn a_problem_that_stays_is_told_again() {
        let day = 24 * 60;
        assert_eq!(told(2 * day, |_| true, true), [(2, false), (2 + day, false)]);
        assert_eq!(told(8 * day, |_| true, false), [(2, false), (2 + 7 * day, false)]);
    }
}
