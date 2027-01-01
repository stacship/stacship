//! `[webhooks]` of `stacship.toml`: addresses that services such as Stripe call. What they send puts a job in the queue, for
//! an agent or one of `[jobs]`.
//!
//! An event is accepted once its job is saved, and never before its signature was checked. The same event always means the
//! same job, however often it's sent. Nothing here opens the project's database.

use std::collections::BTreeMap;

use aws_lc_rs::constant_time;
use laravel::config::app::App;
use laravel::db::{self, Row};
use laravel::http::HeaderMap;
use laravel::str;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use super::audit;
use super::deploys::Plan;
use super::failures::clean;
use super::metering::Sender;
use super::project_database::Caller;
use super::project_jobs::{self, NewJob, Source};
use super::webhook_formats::{self as formats, Event, Format, Hmac, Message, Sample};
use super::work_settings::{Jobs, invalid, is_name};
use super::{metering, runs, secrets};
use crate::errors::{ApiError, ErrorCode};
use crate::models::{AgentVersion, Project};

const MAX_WEBHOOKS: usize = 50;
/// So that someone who sends nonsense doesn't make the control database write each time.
const REFUSAL_SECONDS: i64 = 10;
/// Of what an address repeats to show that it's ours.
const MAX_QUESTION: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Webhooks(BTreeMap<String, Settings>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Who calls, and so how it's signed.
    pub verify: Format,
    /// The name of the secret that signs.
    pub secret: String,
    /// The one before it, which also counts while the service changes to the new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_secret: Option<String>,
    /// The name of the secret that Meta sends when it asks whether the address is ours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_token: Option<String>,
    /// An agent, or one of `[jobs]`.
    pub starts: String,
    /// How it's signed, for `verify = "hmac"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac: Option<Hmac>,
}

/// A webhook and what happened with it.
#[derive(Debug, Serialize)]
pub struct Webhook {
    pub name: String,
    /// What the service has to call.
    pub url: String,
    #[serde(flatten)]
    pub settings: Settings,
    /// Secrets that it needs and the project doesn't have, or not for webhooks.
    pub missing_secrets: Vec<String>,
    pub last_at: Option<Timestamp>,
    /// The job of the last event.
    pub last_job: Option<String>,
    pub refused_at: Option<Timestamp>,
    pub refused_why: Option<String>,
}

/// What to answer to the service.
#[derive(Debug)]
pub enum Answer {
    /// The job that the event has, also when it came before.
    Saved(String),
    /// The same, for a service that would show the answer to someone.
    SavedQuietly,
    /// The text that shows that the address is ours.
    Question(String),
    /// Only a try, which was right.
    Ping,
}

fn now() -> Timestamp {
    laravel::now().into()
}

fn address(reference: &str, name: &str) -> String {
    let config = laravel::config();
    let server = config.section::<App>().url.trim_end_matches('/');

    format!("{server}/hooks/{reference}/{name}")
}

fn refused(why: &str) -> laravel::Error {
    ApiError::build(
        ErrorCode::SignatureInvalid,
        why.to_owned(),
        "Compare the secret and `verify` in stacship.toml with what the service shows for this webhook.",
    )
}

impl Settings {
    fn secret_names(&self) -> impl Iterator<Item = &String> {
        [Some(&self.secret), self.old_secret.as_ref(), self.verify_token.as_ref()]
            .into_iter()
            .flatten()
    }

    fn check(&self, name: &str) -> laravel::Result<()> {
        if let Some(wrong) = self.secret_names().find(|secret| !secrets::is_name(secret)) {
            return Err(invalid(
                format!("`{}` in webhook `{name}` isn't the name of a secret.", clean(wrong)),
                "Use only the name, such as `secret = \"STRIPE_WEBHOOK\"`. The secret itself never belongs in \
                 stacship.toml: `stacship secrets set STRIPE_WEBHOOK --env-file .env --webhook` saves it.",
            ));
        }
        if (self.verify == Format::Meta) != self.verify_token.is_some() {
            return Err(invalid(
                format!("Webhook `{name}` has `verify_token` without Meta, or Meta without it."),
                "With `verify = \"meta\"`, add `verify_token = \"META_VERIFY_TOKEN\"`, the name of a secret with a text \
                 of your own. Meta's app settings ask for the same text. Others don't have one.",
            ));
        }
        if (self.verify == Format::Hmac) != self.hmac.is_some() {
            return Err(invalid(
                format!("Webhook `{name}` has `hmac` settings without `verify = \"hmac\"`, or the other way round."),
                format!(
                    "For a service that isn't known here, use `verify = \"hmac\"` and add `[webhooks.{name}.hmac]` with at \
                     least `header = \"x-signature\"`."
                ),
            ));
        }
        if let Some(problem) = self.hmac.as_ref().and_then(Hmac::problem) {
            return Err(invalid(
                format!("`[webhooks.{name}.hmac]` isn't right. {problem}"),
                "The service's documentation says which header has the signature, and what is signed.",
            ));
        }

        Ok(())
    }

    /// What starts, and for whom the address is.
    fn does(&self, reference: &str, name: &str) -> String {
        let from = match self.verify {
            Format::Hmac => "is sent",
            Format::Standard => "is sent as Standard Webhooks",
            known => return self.does_for(&format!("{} sends", known.title()), reference, name),
        };

        self.does_for(from, reference, name)
    }

    fn does_for(&self, from: &str, reference: &str, name: &str) -> String {
        format!("{} with what {from} to {}", self.starts, address(reference, name))
    }
}

/// The webhooks of a project, by name.
pub async fn list(project: &Project) -> laravel::Result<Vec<Webhook>> {
    let known: Vec<String> = secrets::list(project)
        .await?
        .into_iter()
        .filter(|secret| secret.webhook)
        .map(|secret| secret.name)
        .collect();

    db::query!(
        "SELECT name, settings, last_at, last_job_id, refused_at, refused_why
         FROM project_webhooks WHERE project_id = {project.id} ORDER BY name"
    )
    .select()
    .await?
    .iter()
    .map(|row| {
        let (name, settings): (String, _) = (row.try_get("name")?, settings(row)?);

        Ok(Webhook {
            url: address(&project.reference, &name),
            missing_secrets: settings
                .secret_names()
                .filter(|name| !known.contains(name))
                .cloned()
                .collect(),
            last_at: row.try_get("last_at")?,
            last_job: row.try_get("last_job_id")?,
            refused_at: row.try_get("refused_at")?,
            refused_why: row.try_get("refused_why")?,
            name,
            settings,
        })
    })
    .collect()
}

fn settings(row: &Row) -> laravel::Result<Settings> {
    Ok(serde_json::from_str(&row.try_get::<String>("settings")?)?)
}

/// The webhook that an address belongs to.
struct Target {
    id: u64,
    project_id: u64,
    name: String,
    settings: Settings,
}

impl Target {
    async fn find(reference: &str, name: &str) -> laravel::Result<Self> {
        let (reference, name) = (clean(reference), clean(name));
        let rows = db::query!(
            "SELECT w.id, w.project_id, w.settings FROM project_webhooks w JOIN projects p ON p.id = w.project_id
             WHERE p.reference = {reference} AND w.name = {name}"
        )
        .select()
        .await?;
        // The same for a project that doesn't exist...
        let row = rows.first().ok_or_else(|| {
            ApiError::build(
                ErrorCode::NotFound,
                "There is no webhook at this address.",
                "Add it as `[webhooks.<name>]` in stacship.toml and run `stacship deploy`, which also shows its address.",
            )
        })?;

        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            settings: settings(row)?,
            name,
        })
    }

    /// Those of these secrets that the project has.
    async fn secrets(&self, names: &[Option<&String>]) -> laravel::Result<Vec<String>> {
        let mut found = Vec::new();
        for name in names.iter().flatten() {
            found.extend(secrets::for_webhook(self.project_id, name).await?);
        }
        if !found.is_empty() {
            return Ok(found);
        }
        let name = names.iter().flatten().next().map_or("", |name| name.as_str());

        Err(ApiError::build(
            ErrorCode::ProjectNotReady,
            format!("This webhook needs the secret `{name}`, which the project doesn't have yet."),
            format!("Put it in `.env` and run `stacship secrets set {name} --env-file .env --webhook`."),
        ))
    }

    async fn accept(&self, headers: &HeaderMap, body: &[u8]) -> laravel::Result<Answer> {
        let keys = self
            .secrets(&[Some(&self.settings.secret), self.settings.old_secret.as_ref()])
            .await?;

        match self.read(&keys, headers, body)? {
            Message::Question(text) => Ok(Answer::Question(text)),
            Message::Ping => {
                self.note(None).await?;
                Ok(Answer::Ping)
            }
            Message::Event(event) => {
                let once = format!("{} {}", self.name, formats::identity(event.id.as_deref(), body));
                let job = db::transaction(async |_| {
                    let job = self.save(event, &once, false).await?;
                    self.note(Some(&job)).await?;

                    Ok(job)
                })
                .await?;

                // Slack shows people what a command answers...
                Ok(match self.settings.verify {
                    Format::Slack => Answer::SavedQuietly,
                    _ => Answer::Saved(job),
                })
            }
        }
    }

    /// What was sent, if the service signed it with one of these.
    fn read(&self, keys: &[String], headers: &HeaderMap, body: &[u8]) -> laravel::Result<Message> {
        let Settings { verify, hmac, .. } = &self.settings;
        let time = laravel::now().timestamp().as_second();
        formats::check(*verify, hmac.as_ref(), keys, headers, body, time).map_err(|why| refused(&why))?;

        formats::read(*verify, hmac.as_ref(), headers, body).map_err(|why| {
            ApiError::build(
                ErrorCode::InvalidBody,
                why,
                "Let the service send JSON, if it can choose.",
            )
        })
    }

    /// Queue what the event starts. The same `once` always means the same job.
    async fn save(&self, event: Event, once: &str, is_test: bool) -> laravel::Result<String> {
        let mut input = Map::from_iter([
            ("webhook".into(), json!(self.name)),
            ("id".into(), json!(event.id)),
            ("event".into(), json!(event.name)),
            ("body".into(), event.body),
        ]);
        if !event.headers.is_empty() {
            input.insert("headers".into(), event.headers.into());
        }
        if is_test {
            input.insert("test".into(), true.into());
        }
        let job = NewJob {
            name: &self.settings.starts,
            input: &input.into(),
            caller: &Caller::Service,
            source: Source::Webhook(&self.name),
            run_at: None,
            priority: 0,
            once: Some(once),
        };
        let (job, _) = project_jobs::enqueue(self.project_id, &job).await?;

        Ok(job)
    }

    /// That something was accepted.
    async fn note(&self, job: Option<&str>) -> laravel::Result<()> {
        let (id, now) = (self.id, now());
        db::query!(
            "UPDATE project_webhooks SET last_at = {now}, last_job_id = coalesce({job}::text, last_job_id) WHERE id = {id}"
        )
        .update()
        .await?;

        Ok(())
    }

    /// So that whoever sets it up sees why nothing arrives. What was sent isn't kept.
    async fn note_refusal(&self, error: laravel::Error) -> laravel::Result<laravel::Error> {
        let Some(why) = error.downcast_ref::<ApiError>().map(|error| error.message.to_string()) else {
            return Ok(error);
        };
        let (id, now) = (self.id, now());
        let before = Timestamp::from(laravel::now() - REFUSAL_SECONDS.seconds());
        db::query!(
            "UPDATE project_webhooks SET refused_at = {now}, refused_why = {why}
             WHERE id = {id} AND (refused_at IS NULL OR refused_at < {before})"
        )
        .update()
        .await?;

        Ok(error)
    }
}

/// Take what a service sent. Once this returns, it's saved.
pub async fn receive(reference: &str, name: &str, headers: &HeaderMap, body: &[u8]) -> laravel::Result<Answer> {
    let target = Target::find(reference, name).await?;
    metering::count_request(target.project_id, Sender::Stranger).await?;

    match target.accept(headers, body).await {
        Ok(answer) => Ok(answer),
        Err(error) => Err(target.note_refusal(error).await?),
    }
}

/// Send an event as the service would, and take it. Returns the job, which is always a new one.
///
/// What the service itself sent last stays as it is, so that a test never looks like a working connection.
pub async fn test(project: &Project, name: &str, sample: &Sample) -> laravel::Result<String> {
    let target = Target::find(&project.reference, name).await?;
    let Settings {
        verify, hmac, secret, ..
    } = &target.settings;
    let keys = target.secrets(&[Some(secret)]).await?;
    let id = format!("test_{}", str::uuid7().simple());
    let time = laravel::now().timestamp().as_second();
    let invalid = |why: String| {
        ApiError::build(
            ErrorCode::InvalidRequest,
            why,
            "Use the name of an event that this service sends, such as `invoice.paid` for Stripe.",
        )
    };
    let (headers, body) = formats::imitate(*verify, hmac.as_ref(), &keys[0], sample, &id, time).map_err(invalid)?;

    match target.read(&keys, &headers, &body)? {
        Message::Event(event) => {
            db::transaction(async |_| {
                // Large, and below everything that a request goes through, which is too much for a thread's stack...
                let job = Box::pin(target.save(event, &format!("{name} test {id}"), true)).await?;
                let summary = format!("Sent a test event to the webhook {name}");
                audit::on_project_by_person(project.id, "webhook.tested", summary).await?;

                Ok(job)
            })
            .await
        }
        Message::Question(_) | Message::Ping => Err(invalid(
            "The service only sends this to see whether the address works, so it starts nothing.".into(),
        )),
    }
}

/// Answer Meta, which asks whether an address is ours before it sends anything there.
pub async fn answer(reference: &str, name: &str, query: &str) -> laravel::Result<String> {
    let target = Target::find(reference, name).await?;
    let Some(token) = &target.settings.verify_token else {
        return Err(ApiError::build(
            ErrorCode::MethodNotAllowed,
            "This webhook only takes `POST`.",
            "Give this address to the service that sends the events.",
        ));
    };
    let given: BTreeMap<_, _> = form_urlencoded::parse(query.as_bytes()).collect();
    let text = |name: &str| given.get(name).map(AsRef::as_ref).unwrap_or_default();

    let result = async {
        let expected = target.secrets(&[Some(token)]).await?;
        let is_right = expected.iter().any(|expected| {
            constant_time::verify_slices_are_equal(expected.as_bytes(), text("hub.verify_token").as_bytes()).is_ok()
        });
        let question = text("hub.challenge");
        if !is_right || text("hub.mode") != "subscribe" || question.is_empty() || question.len() > MAX_QUESTION {
            return Err(refused(
                "This isn't Meta's question with the right verify token, so it isn't answered.",
            ));
        }

        Ok(question.to_owned())
    }
    .await;

    match result {
        Ok(question) => Ok(question),
        Err(error) => Err(target.note_refusal(error).await?),
    }
}

/// New settings, which take effect after the project's tables did.
#[derive(Default)]
pub(super) struct Change {
    project_id: u64,
    wanted: Option<Webhooks>,
    pub plan: Plan,
}

impl Change {
    /// `wanted` is `None` when the deploy doesn't say. `jobs` and `agents` are those that the project has afterwards.
    pub async fn to(
        project: &Project,
        wanted: Option<Webhooks>,
        jobs: &Jobs,
        agents: Option<u64>,
    ) -> laravel::Result<Self> {
        let now = list(project).await?;
        let wanted = wanted.unwrap_or_else(|| {
            let kept = now.iter().map(|old| (old.name.clone(), old.settings.clone()));
            Webhooks(kept.collect())
        });
        if wanted.0.is_empty() && now.is_empty() {
            return Ok(Self::default());
        }
        if wanted.0.len() > MAX_WEBHOOKS {
            return Err(invalid(
                format!("A project can have {MAX_WEBHOOKS} webhooks at most."),
                "Let one webhook take several kinds of events. What it starts gets their name.",
            ));
        }
        let agents = match agents {
            Some(version) => AgentVersion::find(version).await?,
            None => None,
        };
        for (name, webhook) in &wanted.0 {
            if !is_name(name) {
                return Err(invalid(
                    format!("`{}` isn't a name for a webhook.", name.escape_debug()),
                    "Use up to 60 lower case letters, digits, `-` and `_`, such as `[webhooks.stripe]`.",
                ));
            }
            webhook.check(name)?;
            let is_agent = |version: &AgentVersion| version.agents.iter().any(|agent| agent.name == webhook.starts);
            if jobs.get(&webhook.starts).is_none() && !agents.as_ref().is_some_and(is_agent) {
                return Err(invalid(
                    format!(
                        "Webhook `{name}` starts `{}`, which doesn't exist.",
                        clean(&webhook.starts)
                    ),
                    "Set `starts` to the name of an agent or of one of `[jobs]`, or remove the webhook from \
                     stacship.toml.",
                ));
            }
        }
        let mut plan = compare(&project.reference, &now, &wanted);
        let known = secrets::list(project).await?;
        for (name, webhook) in &wanted.0 {
            for secret in webhook.secret_names() {
                if !known.iter().any(|known| known.webhook && known.name == *secret) {
                    plan.notes.push(format!(
                        "Webhook {name} needs the secret {secret}, and refuses everything until it's there. Put it in .env, \
                         then `stacship secrets set {secret} --env-file .env --webhook`"
                    ));
                }
            }
        }

        Ok(Self {
            project_id: project.id,
            wanted: (!plan.changes.is_empty()).then_some(wanted),
            plan,
        })
    }

    pub async fn activate(self) -> laravel::Result<()> {
        let (Some(wanted), project_id) = (self.wanted, self.project_id) else {
            return Ok(());
        };

        db::transaction(async |tx| {
            runs::lock_ready_project(tx, project_id).await?;
            let names = serde_json::to_string(&wanted.0.keys().collect::<Vec<_>>())?;
            tx.query(
                "DELETE FROM project_webhooks
                 WHERE project_id = $1 AND name NOT IN (SELECT json_array_elements_text($2::json))",
            )
            .bind(project_id)
            .bind(names)
            .delete()
            .await?;
            for (name, webhook) in &wanted.0 {
                tx.query(
                    "INSERT INTO project_webhooks (project_id, name, settings) VALUES ($1, $2, $3)
                     ON CONFLICT (project_id, name) DO UPDATE SET settings = excluded.settings",
                )
                .bind(project_id)
                .bind(name.as_str())
                .bind(serde_json::to_string(webhook)?)
                .insert()
                .await?;
            }

            Ok(())
        })
        .await
    }
}

fn compare(reference: &str, now: &[Webhook], wanted: &Webhooks) -> Plan {
    let mut plan = Plan::default();
    for (name, webhook) in &wanted.0 {
        let does = webhook.does(reference, name);
        match now.iter().find(|old| old.name == *name) {
            None => plan.changes.push(format!("Adds webhook {name}, which starts {does}")),
            Some(old) if old.settings != *webhook => {
                plan.changes.push(format!("Webhook {name} now starts {does}"));
            }
            Some(_) => {}
        }
    }
    for old in now.iter().filter(|old| !wanted.0.contains_key(&old.name)) {
        plan.changes.push(format!(
            "Removes webhook {}, so its address refuses everything",
            old.name
        ));
    }
    if !plan.changes.is_empty() {
        plan.files.push("stacship.toml".into());
    }

    plan
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn check(settings: Value) -> bool {
        serde_json::from_value::<Settings>(settings).is_ok_and(|settings| settings.check("shop").is_ok())
    }

    #[test]
    fn mistakes_in_settings_are_refused() {
        let hmac = json!({ "header": "x-signature" });
        for right in [
            json!({ "verify": "stripe", "secret": "STRIPE_WEBHOOK", "starts": "pay" }),
            json!({ "verify": "shopify", "secret": "NEW", "old_secret": "OLD", "starts": "pay" }),
            json!({ "verify": "meta", "secret": "APP", "verify_token": "TOKEN", "starts": "pay" }),
            json!({ "verify": "hmac", "secret": "SHOP", "starts": "pay", "hmac": hmac }),
        ] {
            assert!(check(right.clone()), "{right}");
        }
        for wrong in [
            json!({ "verify": "paypal", "secret": "PAYPAL", "starts": "pay" }),
            json!({ "secret": "STRIPE_WEBHOOK", "starts": "pay" }),
            json!({ "verify": "stripe", "starts": "pay" }),
            // The secret itself...
            json!({ "verify": "stripe", "secret": "whsec_abc", "starts": "pay" }),
            json!({ "verify": "stripe", "secret": "NEW", "old_secret": "whsec_abc", "starts": "pay" }),
            json!({ "verify": "meta", "secret": "APP", "starts": "pay" }),
            json!({ "verify": "stripe", "secret": "APP", "verify_token": "TOKEN", "starts": "pay" }),
            json!({ "verify": "hmac", "secret": "SHOP", "starts": "pay" }),
            json!({ "verify": "stripe", "secret": "SHOP", "starts": "pay", "hmac": hmac }),
            json!({ "verify": "hmac", "secret": "SHOP", "starts": "pay", "hmac": { "header": "x", "signed": "" } }),
            json!({ "verify": "stripe", "secret": "SHOP", "starts": "pay", "url": "x" }),
        ] {
            assert!(!check(wrong.clone()), "{wrong}");
        }
    }
}
