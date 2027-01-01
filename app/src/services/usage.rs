//! What a project's agents used of models, and the limit on what they may spend.
//!
//! Totals are kept for each day and model, so they stay when the details of runs are removed. Months and days are in UTC.

use laravel::ai::StepResponse;
use laravel::db;
use laravel::workflow::RunId;
use serde::Serialize;
use serde_json::json;

use super::failures::mistake;
use super::{audit, model_prices, run_events};
use crate::models::Project;

/// In a cent.
const BILLIONTHS: i64 = 10_000_000;

#[derive(Debug, PartialEq, Serialize)]
pub struct Month {
    /// Such as `2026-12`.
    pub month: String,
    /// In dollars, without the turns whose price nobody knows.
    pub cost: f64,
    /// Whether there are such turns.
    pub has_unknown_costs: bool,
    /// In dollars. Null when there is no limit.
    pub limit: Option<f64>,
    /// The day the prices were last compared with the providers'.
    pub prices_checked_on: &'static str,
    /// The most expensive first.
    pub models: Vec<Model>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Model {
    pub model: String,
    /// How often it was asked. A prompt that uses tools asks several times.
    pub turns: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// Null when any turn's price is unknown.
    pub cost: Option<f64>,
}

fn today() -> String {
    laravel::time::today().to_string()
}

#[allow(clippy::cast_precision_loss)]
fn dollars(billionths: i64) -> f64 {
    billionths as f64 / 1e9
}

/// Record one answer of a model. Call this in the transaction that saves the answer, so it's counted exactly once.
pub(super) async fn record(project_id: u64, run: RunId, model: &str, turn: &StepResponse) -> laravel::Result<()> {
    let day = today();
    let reported = turn.usage.total_tokens() > 0;
    let cost = model_prices::cost(model, &turn.usage, &day).filter(|_| reported);
    let (input, output) = (
        i64::try_from(turn.usage.input_tokens)?,
        i64::try_from(turn.usage.output_tokens)?,
    );
    let (priced, unpriced) = (cost.unwrap_or_default(), i64::from(cost.is_none()));
    db::query!(
        "INSERT INTO usage_days AS u (project_id, day, model, turns, input_tokens, output_tokens, cost, unpriced_turns)
         VALUES ({project_id}, {day}::text::date, {model}, 1, {input}, {output}, {priced}, {unpriced})
         ON CONFLICT (project_id, day, model) DO UPDATE SET turns = u.turns + 1,
             input_tokens = u.input_tokens + excluded.input_tokens,
             output_tokens = u.output_tokens + excluded.output_tokens,
             cost = u.cost + excluded.cost, unpriced_turns = u.unpriced_turns + excluded.unpriced_turns"
    )
    .insert()
    .await?;

    let event = json!({
        "model": model,
        "input_tokens": input,
        "output_tokens": output,
        "cost": cost.map(dollars),
    });
    run_events::record(run, run_events::MODEL_ANSWERED, &event).await
}

/// Refuse to ask a model when the project has spent its month's limit.
///
/// A turn's cost is only known afterwards, so the turns that are running then can go over it.
pub(super) async fn check_limit(project_id: u64, model: &str) -> laravel::Result<()> {
    let limit = db::query!("SELECT monthly_limit FROM projects WHERE id = {project_id}")
        .scalar::<Option<i64>>()
        .await?
        .flatten();
    let Some(limit) = limit else {
        return Ok(());
    };
    let day = today();
    if !model_prices::is_known(model, &day) {
        return Err(mistake(format!(
            "this project has a monthly limit, and StacShip doesn't know what `{model}` costs. Use a model with a known \
             price, or ask an owner or admin to remove the limit in the dashboard"
        )));
    }
    let spent = db::query!(
        "SELECT coalesce(sum(cost), 0)::bigint FROM usage_days
         WHERE project_id = {project_id} AND day >= date_trunc('month', {day}::text::date)"
    )
    .scalar::<i64>()
    .await?
    .unwrap_or_default();
    if spent < limit.saturating_mul(BILLIONTHS) {
        return Ok(());
    }

    Err(mistake(format!(
        "this project has spent its monthly limit for models, ${}.{:02}. An owner or admin can raise it in the \
         dashboard, under Agents. Then try the run again",
        limit / 100,
        limit % 100
    )))
}

/// What the project used in the current month.
pub async fn this_month(project: &Project) -> laravel::Result<Month> {
    let (project_id, day) = (project.id, today());
    let rows = db::query!(
        "SELECT model, sum(turns)::bigint AS turns, sum(input_tokens)::bigint AS input_tokens,
             sum(output_tokens)::bigint AS output_tokens, sum(cost)::bigint AS cost,
             sum(unpriced_turns)::bigint AS unpriced_turns
         FROM usage_days WHERE project_id = {project_id} AND day >= date_trunc('month', {day}::text::date)
         GROUP BY model ORDER BY sum(cost) DESC, model"
    )
    .select()
    .await?;
    let (mut total, mut has_unknown_costs, mut models) = (0, false, Vec::new());
    for row in rows {
        let (cost, unpriced): (i64, i64) = (row.try_get("cost")?, row.try_get("unpriced_turns")?);
        total += cost;
        has_unknown_costs |= unpriced > 0;
        models.push(Model {
            model: row.try_get("model")?,
            turns: row.try_get("turns")?,
            input_tokens: row.try_get("input_tokens")?,
            output_tokens: row.try_get("output_tokens")?,
            cost: (unpriced == 0).then(|| dollars(cost)),
        });
    }

    Ok(Month {
        month: day[.."2026-12".len()].into(),
        cost: dollars(total),
        has_unknown_costs,
        limit: project.monthly_limit.map(|cents| dollars(cents * BILLIONTHS)),
        prices_checked_on: model_prices::checked_on(),
        models,
    })
}

/// Change what the project's agents may spend on models in a month, in cents. Only a person in the dashboard may, because
/// a coding agent mustn't raise its own budget.
pub async fn set_limit(project: &Project, cents: Option<i64>) -> laravel::Result<()> {
    db::transaction(async |_| {
        Project::query()
            .filter(Project::id.eq(project.id))
            .update()
            .monthly_limit(cents)
            .await?;
        let summary = match cents {
            Some(cents) => format!(
                "Set the monthly limit for models to ${}.{:02}",
                cents / 100,
                cents % 100
            ),
            None => "Removed the monthly limit for models".into(),
        };

        audit::on_project(project.id, "limit.changed", summary).await
    })
    .await
}
