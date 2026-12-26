use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Form, Path, Query, State},
    http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, LOCATION},
    http::{HeaderMap, HeaderName, Method, StatusCode},
    middleware,
    response::{IntoResponse, Json, Redirect, Response},
    routing::{delete, get, post},
    Router,
};
use axum_csrf::{CsrfConfig, CsrfLayer, CsrfToken};
use serde::Serialize;
use sqlx::postgres::PgPool;
use std::collections::HashMap;
use std::env;
use std::sync::Arc;
use tower_cookies::{CookieManagerLayer, Cookies, Key};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{error, info, warn};

mod api;
mod cleanup;
mod cloudflare;
mod config;
mod discord;
mod errors;
mod forms;
mod gdrive;
mod limits;
mod oauth;
mod paste;
mod recaptcha;
mod runtime;
mod s3;
mod session;
mod static_files;
mod templates;
mod utils;
mod yourdata;

#[tokio::main]
async fn main() -> Result<(), anyhow::Error> {
    // Set up the tracing subscriber
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init(); // Initialize the subscriber

    // Connect to the database
    let db_url = env::var("DATABASE_URL").unwrap_or_else(|_| {
        error!("DATABASE_URL environment variable not set");
        std::process::exit(1);
    });

    let db = match PgPool::connect(&db_url).await {
        Ok(pool) => pool,
        Err(err) => {
            error!("Failed to connect to database: {}", err);
            std::process::exit(1);
        }
    };

    let config = config::AppConfig::new();
    let cookie_key = Key::from(config.cookie_key.as_bytes());

    let shared_state = Arc::new(runtime::AppState {
        config,
        cookie_key,
        db,
    });

    s3::init_s3_client(&shared_state).await;
    discord::init_discord_client(&shared_state);
    gdrive::init_drive_client(&shared_state);

    // Each background loop gets its own task. In a single join!, a panic in one
    // loop would take the other one down with it.
    let views_state = shared_state.clone();
    tokio::spawn(async move {
        paste::update_views(&views_state, true).await;
    });

    let cache_state = shared_state.clone();
    tokio::spawn(async move {
        cloudflare::cleanup_cache(&cache_state, true, true).await;
    });

    let cleanup_state = shared_state.clone();
    tokio::spawn(async move {
        cleanup::run(&cleanup_state).await;
    });

    let bind_addr = format!(
        "{}:{}",
        shared_state.config.bind_addr, shared_state.config.port
    );

    let csrf_key = axum_csrf::Key::from(shared_state.config.cookie_key.as_bytes());
    let csrf_config = CsrfConfig::new()
        .with_cookie_name(utils::get_cookie_name(&shared_state, "xsrf").as_str())
        .with_cookie_path("/pastebin/")
        .with_cookie_same_site(utils::get_cookie_samesite(&shared_state))
        .with_secure(shared_state.config.cookie_secure)
        .with_key(Some(csrf_key))
        .with_salt(shared_state.config.cookie_salt.clone())
        .with_lifetime(time::Duration::seconds(0));

    let cors = CorsLayer::new()
        .allow_methods([Method::DELETE, Method::POST])
        .allow_headers([AUTHORIZATION, CONTENT_TYPE])
        .allow_origin([
            // FIXME: this ought to be configurable
            "https://play.achaea.com",
            "https://play.aetolia.com",
            "https://play.imperian.com",
            "https://play.lusternia.com",
            "https://play.starmourn.com",
        ].map(|url| url.parse().expect("valid origin URL")));

    // build our application with routes. Only the two paste upload routes get the
    // big body limit; everything else gets the small default set below.
    let app = Router::new()
        .route("/pastebin/api/v1/create", limits::paste_upload(post(api::create)))
        .route("/pastebin/api/v1/{paste_id}", delete(api::delete))
        .layer(cors)
        .route("/pastebin/api/v1/about", get(api::about))
        .route("/pastebin/api/v1/regenerate", post(api::regenerate))
        .route("/pastebin/", get(pastebin).merge(limits::paste_upload(post(newpaste))))
        .route("/pastebin/{paste_id}", get(getpaste).patch(editpaste).delete(delpaste))
        .route("/pastebin/auth/logout", post(logout))
        .route("/pastebin/mypastes", get(mypastes))
        .route("/pastebin/mypastes/claim", post(claim_pastes))
        .layer(DefaultBodyLimit::max(limits::SMALL_BODY_LIMIT))
        .layer(CsrfLayer::new(csrf_config))
        .route("/pastebin/auth/discord/start", get(discord::start))
        .route("/pastebin/auth/discord/finish", get(discord::finish))
        .route("/pastebin/auth/gdrive/start", get(gdrive::auth_start))
        .route("/pastebin/auth/gdrive/finish", get(gdrive::auth_finish))
        .route("/pastebin/about", get(about))
        .route("/pastebin/yourdata", get(yourdata))
        .route("/pastebin/search/", get(search))
        // Keeps signed in browsers signed in by renewing the login cookie on every
        // request that has it. A layer only wraps the routes above it, and the two
        // content routes below are cached as `public`, so they stay out of it:
        // a Set-Cookie must never end up in a shared cache.
        .layer(middleware::from_fn_with_state(
            shared_state.clone(),
            utils::refresh_auth_cookie,
        ))
        .route("/pastebin/s3-proxy/{*object_key}", get(gets3content))
        .route("/pastebinc/{paste_id}/content", get(getdrivecontent))
        .layer(CookieManagerLayer::new())
        .layer(middleware::from_fn_with_state(
            shared_state.clone(),
            utils::extra_sugar),
        )
        .layer(middleware::from_fn_with_state(
            shared_state.clone(),
            utils::csp,
        ))
        .layer(TraceLayer::new_for_http())
        .route("/", get(|| async { Redirect::permanent("/pastebin/") }))
        .route("/static/{*path}", get(static_files::handler))
        .route("/llms.txt", get(llms))
        .route("/robots.txt", get(robots))
        .route("/health", get(health))
        .fallback(notfound)
        .with_state(shared_state.clone());

    // run it
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    info!("listening on {}", listener.local_addr().unwrap());

    // On a shutdown signal, stop taking new connections and let in-flight
    // requests finish, then flush whatever is still in memory. The drain is
    // bounded: Fly kills us shortly after the signal (5s unless configured
    // otherwise), and the final flush matters more than a slow client does.
    let (drain_tx, drain_rx) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app).with_graceful_shutdown(async {
        let _ = drain_rx.await;
    });
    let mut server = tokio::spawn(async move { server.await });

    tokio::select! {
        result = &mut server => {
            // The server stopped by itself, which only happens on an error.
            result??;
        }
        _ = runtime::shutdown_signal() => {
            info!("Shutting down...");
            let _ = drain_tx.send(());
            if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut server).await.is_err() {
                warn!("Some requests were still running after {:?}, flushing anyway", SHUTDOWN_DRAIN_TIMEOUT);
            }
        }
    }

    // In-flight requests are done (or given up on), so nothing new will be
    // counted after this.
    tokio::join!(
        paste::update_views(&shared_state, false),
        cloudflare::cleanup_cache(&shared_state, false, true),
    );
    shared_state.db.close().await;

    Ok(())
}

const X_ROBOTS_TAG: HeaderName = HeaderName::from_static("x-robots-tag");

/// How long to wait for in-flight requests on shutdown before flushing anyway.
const SHUTDOWN_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[allow(dead_code)]
async fn index(State(state): State<Arc<runtime::AppState>>) -> templates::BaseTemplate {
    templates::BaseTemplate {
        static_domain: state.config.static_domain.clone(),
    }
}

async fn about(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
) -> impl IntoResponse {
    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let template = templates::AboutTemplate {
        static_domain: state.config.static_domain.clone(),
        user_id,
    };

    templates::HtmlTemplate(template)
}

async fn pastebin(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    token: CsrfToken,
) -> impl IntoResponse {
    let (user_id, _) = utils::get_user_id(&state, &cookies);

    let recaptcha_key = if state.config.recaptcha_enabled {
        state.config.recaptcha_key.clone()
    } else {
        String::new()
    };

    let template = templates::PastebinTemplate {
        static_domain: state.config.static_domain.clone(),
        recaptcha_key,
        csrf_token: token.authenticity_token().unwrap(),
        user_id,
    };

    (token, templates::HtmlTemplate(template))

}

async fn newpaste(
    State(state): State<Arc<runtime::AppState>>,
    headers: HeaderMap,
    cookies: Cookies,
    token: CsrfToken,
    Form(payload): Form<forms::PasteForm>,
) -> Result<Response, errors::PastebinError> {
    let (user_id, session_id) = utils::get_user_id(&state, &cookies);

    // Verify the CSRF token
    if token.verify(&payload.csrf_token).is_err() {
        return Err(errors::PastebinError::Auth("CSRF token is not valid!".to_string()));
    }

    // Verify the recaptcha response
    let score = recaptcha::verify(&state.config.recaptcha_secret, "paste", &payload.token)
        .await
        .unwrap_or_else(|err| {
            error!("Error verifying recaptcha: {}", err);
            0.0
        });

    let gdrive_token = gdrive::get_drive_token(&state, &cookies);
    if payload.destination == forms::ValidDestination::GDrive && gdrive_token.is_empty() {
        return Err(errors::PastebinError::Auth("Google Drive not authorized!".to_string()));
    }

    // Create the paste
    let anonymous = user_id.is_none();
    let paste_id = paste::new_paste(&state, &payload, score, user_id, session_id, &gdrive_token).await?;

    // Remember the new paste in this browser, but only when nobody owns it. A
    // signed in person's paste is theirs through their account, and the cookie
    // is the list of pastes still waiting to be claimed (My Pastes shows them,
    // and the page nudges people to go and claim them).
    if anonymous {
        session::update_session(&state, &cookies, &paste_id);
    }

    // Check for the presence of the X-Requested-With header
    if headers.contains_key("X-Requested-With") {
        Ok((StatusCode::OK, paste_id).into_response())
    } else {
        Ok((
            StatusCode::SEE_OTHER,
            [(LOCATION, format!("/pastebin/{}", paste_id))],
            "",
        )
            .into_response())
    }
}

async fn getpaste(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    token: CsrfToken,
    Path(paste_id): Path<String>,
) -> Result<Response, errors::PastebinError> {
    let paste = paste::Paste::get(&state.db, &paste_id).await?;

    // Verify ownership
    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let mut owned = session::is_paste_in_session(&state, &cookies, &paste_id);
    if user_id.is_some() && user_id == paste.user_id {
        owned = true;
    }

    let views = paste.get_views().await;
    let template = templates::PasteTemplate {
        static_domain: state.config.static_domain.clone(),
        content_url: paste.get_content_url(&state.config.s3_bucket_url),
        csrf_token: token.authenticity_token().unwrap(),
        user_id,
        paste,
        views,
        owned,
    };

    // Pastes shouldn't show up in search engines: it keeps spammers from using
    // this site to get their links ranked, and keeps people's logs out of results.
    Ok((
        [(X_ROBOTS_TAG, "noindex")],
        token,
        templates::HtmlTemplate(template),
    )
        .into_response())
}

async fn editpaste(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    token: CsrfToken,
    Path(paste_id): Path<String>,
    Form(payload): Form<forms::PasteEditForm>,
) -> Result<Response, errors::PastebinError> {
    // Verify the CSRF token
    if token.verify(&payload.csrf_token).is_err() {
        return Err(errors::PastebinError::Auth("CSRF token is not valid!".to_string()));
    }

    let paste = paste::Paste::get(&state.db, &paste_id).await?;

    // Verify ownership
    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let mut owned = session::is_paste_in_session(&state, &cookies, &paste_id);
    if user_id.is_some() && user_id == paste.user_id {
        owned = true;
    }
    if !owned {
        return Err(errors::PastebinError::Auth("You don't own this paste!".to_string()));
    }

    paste.edit(&state, &payload.title, &payload.tags).await?;

    Ok((StatusCode::OK, paste_id).into_response())
}

async fn delpaste(
    State(state): State<Arc<runtime::AppState>>,
    headers: HeaderMap,
    cookies: Cookies,
    token: CsrfToken,
    Path(paste_id): Path<String>,
    Form(payload): Form<forms::PasteDeleteForm>,
) -> Result<Response, errors::PastebinError> {
    // Verify the CSRF token
    if token.verify(&payload.csrf_token).is_err() {
        return Err(errors::PastebinError::Auth("CSRF token is not valid!".to_string()));
    }

    let paste = paste::Paste::get(&state.db, &paste_id).await?;

    // Verify ownership
    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let mut owned = session::is_paste_in_session(&state, &cookies, &paste_id);
    if user_id.is_some() && user_id == paste.user_id {
        owned = true;
    }
    if !owned {
        return Err(errors::PastebinError::Auth("You don't own this paste!".to_string()));
    }

    paste.delete(&state).await?;

    // A paste that's gone can't be claimed, so this browser shouldn't remember
    // it any more (the "you have unclaimed pastes" nudge goes by that list).
    session::forget(&state, &cookies, std::slice::from_ref(&paste_id));

    // Check for the presence of the X-Requested-With header
    if headers.contains_key("X-Requested-With") {
        Ok((StatusCode::OK, "/pastebin/").into_response())
    } else {
        Ok((StatusCode::SEE_OTHER, [(LOCATION, "/pastebin/")], "").into_response())
    }
}

async fn gets3content(
    State(state): State<Arc<runtime::AppState>>,
    Path(object_key): Path<String>,
) -> Result<Response, errors::PastebinError> {
    #[cfg(not(debug_assertions))]
    {
        let _ = (state, object_key);
        return Err(errors::PastebinError::Forbidden(
            "S3 proxy is available only in debug builds".to_string(),
        ));
    }

    #[cfg(debug_assertions)]
    {
        let object = s3::get(&state, &object_key)
            .await
            .map_err(errors::PastebinError::Storage)?;

        let mut headers = HeaderMap::new();
        headers.insert(CACHE_CONTROL, "public, max-age=15552000".parse().unwrap());

        if let Some(content_disposition) = object.content_disposition() {
            if let Ok(value) = content_disposition.parse() {
                headers.insert(CONTENT_DISPOSITION, value);
            }
        }
        if let Some(content_type) = object.content_type() {
            if let Ok(value) = content_type.parse() {
                headers.insert(CONTENT_TYPE, value);
            }
        }
        if let Some(content_encoding) = object.content_encoding() {
            if let Ok(value) = content_encoding.parse() {
                headers.insert(axum::http::header::CONTENT_ENCODING, value);
            }
        }

        let mut response = Response::new(Body::new(object.body.into_inner()));
        *response.headers_mut() = headers;
        Ok(response)
    }
}

async fn getdrivecontent(
    State(state): State<Arc<runtime::AppState>>,
    headers: HeaderMap,
    Path(paste_id): Path<String>,
) -> Result<Response, errors::PastebinError> {
    if !headers.contains_key("X-Requested-With") {
        return Ok((
            StatusCode::TEMPORARY_REDIRECT,
            [(LOCATION, format!("/pastebin/{}", paste_id))],
            "",
        )
            .into_response());
    }

    let paste = paste::Paste::get(&state.db, &paste_id).await?;

    if let Some(gdrivedl_url) = &paste.gdrivedl {
        let response = match reqwest::get(gdrivedl_url).await {
            Ok(response) => response,
            Err(err) => {
                return Err(errors::PastebinError::ExternalService(err.to_string()));
            }
        };

        if !response.status().is_success() {
            // Remove metadata if Google Drive returns a 404
            if response.status() == StatusCode::NOT_FOUND {
                paste.delete(&state).await?;

                return Err(errors::PastebinError::NotFound("Paste not found".to_string()));
            } else {
                return Err(errors::PastebinError::ExternalService("Google Drive wouldn't talk to us!".to_string()));
            }
        }

        let mut headers = HeaderMap::new();
        headers.insert(CACHE_CONTROL, "public, max-age=15552000".parse().unwrap());

        // Use upstream content_disposition header if present
        if let Some(content_disposition) = response.headers().get(CONTENT_DISPOSITION) {
            headers.insert(CONTENT_DISPOSITION, content_disposition.clone());
        }

        let mut our_response = Response::new(Body::from_stream(response.bytes_stream()));
        *our_response.headers_mut() = headers;
        Ok(our_response)
    } else {
        Err(errors::PastebinError::NotFound("Paste not found".to_string()))
    }
}

/// Deepest search page we'll serve (10 pastes per page).
const MAX_SEARCH_PAGE: i64 = 1000;

async fn mypastes(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    token: CsrfToken,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, errors::PastebinError> {
    // Both views have edit and delete buttons, and the claim form, and they all
    // need a CSRF token.
    let csrf_token = token.authenticity_token().map_err(|err| {
        errors::PastebinError::Internal(format!("Failed to build a CSRF token: {}", err))
    })?;
    let s3_bucket_url = state.config.s3_bucket_url.clone();

    // Signed out visitors get the anonymous pastes made from this browser, as
    // remembered by the _pb_session cookie, and a banner inviting them to sign in.
    // No searching or paging: there are never more than MAX_SESSION_PASTES.
    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let Some(user_id) = user_id else {
        let paste_ids = Vec::from(session::get_session(&state, &cookies));
        let pastes = if paste_ids.is_empty() {
            Vec::new()
        } else {
            paste::Paste::list_for_session(&state.db, &paste_ids).await?
        };

        let total = pastes.len() as i64;
        return Ok(my_pastes_response(token, templates::MyPastesTemplate {
            static_domain: state.config.static_domain.clone(),
            s3_bucket_url,
            user_id: None,
            csrf_token,
            found: Vec::new(),
            pastes,
            page: 1,
            pages: 1,
            total,
            tags: String::new(),
            active_tags: Vec::new(),
            title: String::new(),
        }));
    };

    let tags = paste::fix_tags(&params.get("tags").cloned());
    let title = params
        .get("title")
        .map(|s| s.trim().chars().take(50).collect::<String>())
        .unwrap_or_default();

    // Negative pages would give Postgres a bad OFFSET and huge ones would be
    // slow, so keep the page within 1..=MAX_SEARCH_PAGE.
    let page: i64 = params
        .get("page")
        .map(|s| s.parse().unwrap_or(1))
        .unwrap_or(1)
        .clamp(1, MAX_SEARCH_PAGE);

    let (mut pastes, total) =
        paste::Paste::list_for_user(&state.db, &user_id, &tags, &title, page).await?;

    let per_page = paste::MY_PASTES_PER_PAGE;
    let pages = (total / per_page) + if total % per_page > 0 { 1 } else { 0 };
    let pages = pages.max(1);

    // A page past the end (an old bookmark, or pastes were deleted since): show
    // the last page instead of an empty one with no way back.
    let page = if page > pages && total > 0 {
        pastes = paste::Paste::list_for_user(&state.db, &user_id, &tags, &title, pages)
            .await?
            .0;
        pages
    } else {
        page
    };

    // Anonymous pastes from this browser that can be claimed. Nothing to look up
    // when the cookie is empty.
    let remembered = Vec::from(session::get_session(&state, &cookies));
    let found = if remembered.is_empty() {
        Vec::new()
    } else {
        paste::Paste::list_for_session(&state.db, &remembered).await?
    };

    Ok(my_pastes_response(token, templates::MyPastesTemplate {
        static_domain: state.config.static_domain.clone(),
        s3_bucket_url,
        user_id: Some(user_id),
        csrf_token,
        found,
        pastes,
        page,
        pages,
        total,
        tags: params.get("tags").cloned().unwrap_or_default(),
        active_tags: tags,
        title,
    }))
}

/// A list of pastes, signed in or not, shouldn't end up in search engines, and
/// it's personal, so no shared cache (Cloudflare, say) should keep a copy.
/// The page also sets the CSRF cookie that goes with the token in its forms.
fn my_pastes_response(token: CsrfToken, template: templates::MyPastesTemplate) -> Response {
    (
        token,
        [
            (X_ROBOTS_TAG, "noindex"),
            (CACHE_CONTROL, "private, no-store"),
        ],
        templates::HtmlTemplate(template),
    )
        .into_response()
}

/// A friendly look at what the signed in person has pasted: how many pastes, how
/// much data, and a vague chart of when. Everything on it is theirs alone, so
/// signed out visitors are sent to sign in and come straight back, and like My
/// Pastes it stays out of search engines and shared caches.
///
/// There are no forms on the page, so unlike My Pastes it doesn't need a CSRF
/// token and sits outside the CSRF layer.
async fn yourdata(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
) -> Result<Response, errors::PastebinError> {
    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let Some(user_id) = user_id else {
        return Ok(
            Redirect::to("/pastebin/auth/discord/start?next=/pastebin/yourdata").into_response(),
        );
    };

    let now = chrono::Utc::now();
    let stats = yourdata::stats(&state.db, &user_id).await?;
    let counts = yourdata::monthly_counts(&state.db, &user_id, yourdata::window_start(now)).await?;
    let bars = yourdata::activity_bars(&counts, now);
    let recent = bars.iter().map(|bar| bar.total).sum();
    let top_pastes = yourdata::top_pastes(&state.db, &user_id).await?;

    Ok((
        [
            (X_ROBOTS_TAG, "noindex"),
            (CACHE_CONTROL, "private, no-store"),
        ],
        templates::HtmlTemplate(templates::YourDataTemplate {
            static_domain: state.config.static_domain.clone(),
            user_id: Some(user_id),
            stats,
            bars,
            recent,
            top_pastes,
        }),
    )
        .into_response())
}

/// Moves the ticked pastes from this browser into the signed in account.
async fn claim_pastes(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    token: CsrfToken,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, errors::PastebinError> {
    let csrf_error = || errors::PastebinError::Auth("CSRF token is not valid!".to_string());

    let form = forms::ClaimForm::from_pairs(pairs).ok_or_else(csrf_error)?;
    if token.verify(&form.csrf_token).is_err() {
        return Err(csrf_error());
    }

    let (user_id, _) = utils::get_user_id(&state, &cookies);
    let Some(user_id) = user_id else {
        return Err(errors::PastebinError::Auth("Please sign in first!".to_string()));
    };

    // Never trust the form alone: only pastes this browser really made can be
    // claimed. Paste::claim then skips any that have an owner by now.
    let remembered = session::get_session(&state, &cookies);
    let paste_ids = session::claimable(&form.paste_ids, &remembered);
    if !paste_ids.is_empty() {
        let claimed = paste::Paste::claim(&state.db, &user_id, &paste_ids).await?;
        info!("{} claimed {} anonymous paste(s)", user_id, claimed);

        // They have an owner now, so this browser no longer needs to remember
        // them. Any that were left unticked stay in the cookie to claim later.
        session::forget(&state, &cookies, &paste_ids);
    }

    Ok(Redirect::to("/pastebin/mypastes").into_response())
}

async fn search(
    State(state): State<Arc<runtime::AppState>>,
    headers: HeaderMap,
    cookies: Cookies,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, errors::PastebinError> {
    if !params.contains_key("tags") {
        return Err(errors::PastebinError::Validation("No tags parameter found".to_string()));
    }

    let tags = paste::fix_tags(&params.get("tags").map(|s| s.to_owned()));
    if tags.is_empty() {
        return Err(errors::PastebinError::Validation("Tags parameter is empty".to_string()));
    }

    // Pages below 1 would give Postgres a negative OFFSET (an error), and giant
    // values would be slow or overflow. One past the max is allowed through so
    // it gets a clean empty page instead of an error.
    let page: i64 = params
        .get("page")
        .map(|s| s.parse().unwrap_or(1))
        .unwrap_or(1)
        .clamp(1, MAX_SEARCH_PAGE + 1);

    if !headers.contains_key("X-Requested-With") {
        let (user_id, _) = utils::get_user_id(&state, &cookies);
        let template = templates::SearchTemplate {
            static_domain: state.config.static_domain.clone(),
            user_id,
        };
        return Ok(templates::HtmlTemplate(template).into_response());
    }

    let pastes = if page > MAX_SEARCH_PAGE {
        Vec::new()
    } else {
        paste::Paste::search(&state.db, &tags, page).await?
    };

    #[derive(Serialize)]
    #[serde(untagged)]
    enum ResponseValue {
        Pastes(Vec<paste::SearchPaste>),
        Tags(Vec<String>),
        Page(i64),
    }

    let mut response: HashMap<&str, ResponseValue> = HashMap::new();
    response.insert("page", ResponseValue::Page(page + 1));
    response.insert("pastes", ResponseValue::Pastes(pastes));
    response.insert("tags", ResponseValue::Tags(tags));

    Ok((StatusCode::OK, Json(response)).into_response())
}

async fn logout(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    headers: HeaderMap,
) -> impl IntoResponse {
    let cookies = cookies.private(&state.cookie_key);
    cookies.remove(utils::build_auth_cookie(&state, "".to_string()));

    // Back to the page they signed out from, or the home page.
    let next = oauth::next_after_sign_out(&headers).unwrap_or_else(|| "/pastebin/".to_string());
    (StatusCode::SEE_OTHER, [(LOCATION, next)], "").into_response()
}

async fn robots() -> impl IntoResponse {
    (
        StatusCode::OK,
        "User-agent: *\nDisallow: /*/content\nAllow: /",
    )
        .into_response()
}

async fn llms() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "text/plain; charset=utf-8")],
        include_str!("../static/llms.txt"),
    )
        .into_response()
}

async fn health() -> impl IntoResponse {
    #[derive(Serialize)]
    struct Health {
        status: &'static str,
    }

    (StatusCode::OK, Json(Health { status: "UP" }))
}

// Fallback handler for 404 errors
async fn notfound() -> Response {
    utils::not_found_response()
}
