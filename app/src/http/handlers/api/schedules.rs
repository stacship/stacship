//! The schedules of a project, which are set up in `stacship.toml`, and pausing them.

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::ApiKey;
use crate::services::schedules::{self, Schedule};

pub async fn index(key: Authenticated<ApiKey>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "schedules": schedules::list(key.project_id).await? })))
}

pub async fn pause(key: Authenticated<ApiKey>, Params(schedule): Params<String>) -> laravel::Result<Json<Schedule>> {
    let paused = schedules::pause(key.project_id, &schedule, &format!("key {}", key.name)).await?;

    Ok(Json(paused))
}

pub async fn resume(key: Authenticated<ApiKey>, Params(schedule): Params<String>) -> laravel::Result<Json<Schedule>> {
    Ok(Json(schedules::resume(key.project_id, &schedule).await?))
}
