use crate::errors::{ApiError, PastebinError};
use crate::forms;
use crate::paste;
use crate::runtime;
use crate::templates;
use crate::utils;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Form, Json as JsonForm, Path, State};
use axum_csrf::CsrfToken;
use axum_extra::{TypedHeader, headers::Host};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use chrono::Utc;
use serde::Serialize;
use sqlx::Error::RowNotFound;
use sqlx::{query, query_scalar};
use std::sync::Arc;
use tower_cookies::Cookies;
use tracing::{error, info, warn};

const DAILY_LIMIT: u8 = 50; // we allow 50 pastes per user per day

async fn get_count(state: &Arc<runtime::AppState>, user_id: &str) -> u8 {
    let count: i64 = match query_scalar!(
        r#"SELECT COUNT(id) FROM pastebin WHERE user_id=$1 AND date >= date_trunc('day', now())"#,
        user_id
    ).fetch_one(&state.db).await {
        Ok(cnt) => cnt.unwrap_or(0),
        Err(err) => {
            error!("Failed to fetch daily count for {}: {:?}", user_id, err);
            0
        },
    };

    count.clamp(0, u8::MAX as i64) as u8
}

/// Postgres is the source of truth for the daily count (there's a user_id/date index
/// for it), so the limit holds no matter how many instances are running.
async fn rate_limited(state: &Arc<runtime::AppState>, user_id: &str) -> bool {
    get_count(state, user_id).await >= DAILY_LIMIT
}

/// How long until the daily limit starts over, for the Retry-After header.
/// The count is per calendar day (CURRENT_DATE in Postgres), so this assumes
/// the database runs in UTC. It's only a hint for clients, so being off by the
/// time zone difference would be harmless.
fn seconds_until_utc_midnight() -> u64 {
    let now = Utc::now();
    let next_midnight = now
        .date_naive()
        .succ_opt()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|midnight| midnight.and_utc());

    match next_midnight {
        Some(midnight) => (midnight - now).num_seconds().max(1) as u64,
        None => 3600,
    }
}

#[derive(Serialize)]
struct APISuccess {
    success: bool,
    paste_id: String,
    url: String,
}

async fn identify_user(
    state: &Arc<runtime::AppState>,
    headers: HeaderMap,
) -> Result<(String, String), PastebinError> {
    let token = headers.get("Authorization");
    if token.is_none() {
        return Err(PastebinError::Validation("Missing API token!".to_string()));
    }

    let token = match token.unwrap().to_str() {
        Ok(t) => match t.split_whitespace().last() {
            Some(token) => token.to_string(),
            None => {
                return Err(PastebinError::Validation(
                    "Invalid token format! Expected: Bearer <token>".to_string(),
                ))
            }
        },
        Err(_) => {
            return Err(PastebinError::Validation(
                "Invalid token encoding!".to_string(),
            ))
        }
    };

    let cookies = Cookies::default();
    cookies.add(utils::build_auth_cookie(state, token.to_string()));
    let (user_id, session_id) = utils::get_user_id(state, &cookies);
    let (user_id, session_id) = match (user_id, session_id) {
        (Some(uid), Some(sid)) => (uid, sid),
        _ => return Err(PastebinError::Auth("Invalid API token!".to_string())),
    };

    // Check if user's token has not been revoked
    let token_present: bool = match query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM api_tokens WHERE user_id=$1 AND token=$2)"#,
        &user_id,
        &token,
    ).fetch_one(&state.db).await {
        Ok(present) => present.unwrap_or(false),
        Err(err) => match err {
            RowNotFound => false,
            _ => {
                return Err(PastebinError::Database(err));
            }
        }
    };

    if !token_present {
        // Never log the token itself, it's a bearer secret!
        warn!("Token not found for user: {}", user_id);
        return Err(PastebinError::Auth("Invalid API token! Please generate a new one".to_string()));
    }

    Ok((user_id, session_id))
}

pub async fn create(
    State(state): State<Arc<runtime::AppState>>,
    headers: HeaderMap,
    TypedHeader(hostname): TypedHeader<Host>,
    // Taking the Result ourselves, so a bad body is answered in JSON like every
    // other API error (and not with axum's plain text one).
    payload: Result<JsonForm<forms::PasteAPIForm>, JsonRejection>,
) -> Result<Response, ApiError> {
    let JsonForm(payload) = payload?;
    let (user_id, session_id) = identify_user(&state, headers).await?;

    // The daily limit is on creating pastes only, so it lives here and not in
    // identify_user. Otherwise a user at their limit couldn't even delete pastes!
    if rate_limited(&state, &user_id).await {
        return Err(ApiError::from(PastebinError::TooMany(
            "Eep slow down! Come back tomorrow!".to_string(),
        ))
        .with_retry_after(seconds_until_utc_midnight()));
    }

    let payload = forms::PasteForm {
        content: payload.content,
        title: payload.title,
        tags: payload.tags,
        format: payload.format,
        destination: forms::ValidDestination::DataStore,
        csrf_token: "".to_string(),
        token: "".to_string(),
        encrypted: false,
    };

    // Create the paste, use the special score 0.5 for API pastes
    let paste_id = paste::new_paste(
        &state,
        &payload,
        0.5,
        Some(user_id.clone()),
        Some(session_id),
        "",
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(APISuccess {
            success: true,
            url: format!("https://{}/pastebin/{}", hostname, paste_id),
            paste_id,
        }),
    ).into_response())
}

pub async fn delete(
    State(state): State<Arc<runtime::AppState>>,
    headers: HeaderMap,
    TypedHeader(hostname): TypedHeader<Host>,
    Path(paste_id): Path<String>,
) -> Result<Response, ApiError> {
    let (user_id, _) = identify_user(&state, headers).await?;

    let paste = paste::Paste::get(&state.db, &paste_id).await?;

    if Some(&user_id) == paste.user_id.as_ref() {
        paste.delete(&state).await?;
    } else {
        return Err(PastebinError::Auth("You don't own this paste!".to_string()).into());
    }

    Ok((
        StatusCode::OK,
        Json(APISuccess {
            success: true,
            url: format!("https://{}/pastebin/{}", hostname, paste_id),
            paste_id,
        }),
    ).into_response())
}

fn new_token(state: &Arc<runtime::AppState>, user_id: &str) -> Result<String, PastebinError> {
    utils::mint_api_token(state, user_id)
        .ok_or_else(|| PastebinError::Internal("Failed to mint an API token".to_string()))
}

pub async fn about(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    csrf: CsrfToken,
) -> Result<Response, PastebinError> {
    let (user_id, _) = utils::get_user_id(&state, &cookies);

    if user_id.is_none() {
        let template = templates::APIAboutTemplate {
            static_domain: state.config.static_domain.clone(),
            user_id,
            api_key: "".to_string(),
            csrf_token: "".to_string(),
        };
        return Ok(templates::HtmlTemplate(template).into_response());
    }

    let user_id = user_id.unwrap();

    let api_key: String = match query_scalar!(
        r#"SELECT token FROM api_tokens WHERE user_id=$1 LIMIT 1"#,
        &user_id
    ).fetch_optional(&state.db).await? {
        Some(token) => token,
        None => {
            // First visit: mint a token of its own, so the API key is never the
            // browser's session cookie. If two tabs race here, whoever got in
            // first wins and both pages show that one (the no-op update is what
            // makes RETURNING hand back the existing row).
            let token = new_token(&state, &user_id)?;
            query_scalar!(
                r#"
                INSERT INTO api_tokens (user_id, token)
                VALUES ($1, $2)
                ON CONFLICT (user_id) DO UPDATE
                SET user_id=api_tokens.user_id
                RETURNING token
                "#,
                &user_id,
                &token,
            ).fetch_one(&state.db).await?
        }
    };

    let template = templates::APIAboutTemplate {
        static_domain: state.config.static_domain.clone(),
        user_id: Some(user_id),
        api_key,
        csrf_token: csrf.authenticity_token().map_err(|err| {
            PastebinError::Internal(format!("Failed to build a CSRF token: {}", err))
        })?,
    };
    // The page shows the person's API key, so keep it out of shared caches.
    Ok(([(CACHE_CONTROL, "private, no-store")], templates::HtmlTemplate(template)).into_response())
}

/// Replaces the user's API token with a brand new one. The old token stops
/// working straight away, because `identify_user` wants an exact match in the table.
pub async fn regenerate(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    csrf: CsrfToken,
    Form(payload): Form<forms::RegenerateTokenForm>,
) -> Result<Response, PastebinError> {
    if csrf.verify(&payload.csrf_token).is_err() {
        return Err(PastebinError::Auth("CSRF token is not valid!".to_string()));
    }

    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let Some(user_id) = user_id else {
        return Err(PastebinError::Auth("Please sign in first!".to_string()));
    };

    let token = new_token(&state, &user_id)?;
    query!(
        r#"
        INSERT INTO api_tokens (user_id, token)
        VALUES ($1, $2)
        ON CONFLICT (user_id) DO UPDATE
        SET token=$2, created_at=CURRENT_TIMESTAMP
        "#,
        &user_id,
        &token,
    ).execute(&state.db).await?;

    // Never log the token itself, it's a bearer secret!
    info!("API token regenerated for user: {}", user_id);

    Ok(Redirect::to("/pastebin/api/v1/about").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_is_somewhere_within_the_next_day() {
        let seconds = seconds_until_utc_midnight();
        assert!((1..=86_400).contains(&seconds), "got {seconds}");
    }
}
