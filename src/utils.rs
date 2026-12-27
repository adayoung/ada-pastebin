use crate::{forms::ValidDestination, runtime};
use crate::templates;
use crate::errors::PastebinError;
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use brotli::CompressorWriter;
use sha2::{Sha256, Digest};
use std::io::Write;
use std::sync::Arc;
use tower_cookies::{
    cookie::{time::Duration, SameSite},
    Cookie, Cookies,
};
use tracing::error;

pub async fn extra_sugar(
    State(state): State<Arc<runtime::AppState>>,
    request: Request,
    next: Next
) -> Result<impl IntoResponse, Response> {
    let headers = request.headers().clone();

    if let Some(hostname) = headers.get("Host") {
        let hostname = hostname.to_str().map_err(|_| {
            PastebinError::Validation("Invalid Host header".to_string()).into_response()
        })?;
        if !state.config.allowed_domains.iter().any(|d| d == hostname) {
            return Err(PastebinError::Forbidden("Forbidden".to_string()).into_response());
        }
    } else {
        return Err(PastebinError::Validation("Missing Host header".to_string()).into_response());
    }

    let mut response = next.run(request).await;

    let mut sugar = vec![
        ("Ada", String::from("*skips about* Hi! <3 ^_^")),
        ("X-Content-Type-Options", String::from("nosniff")),
        (
            "Referrer-Policy",
            String::from("strict-origin-when-cross-origin"),
        ),
        (
            "Strict-Transport-Security",
            String::from("max-age=31536000"),
        ),
    ];

    // Add Permissions-Policy header
    sugar.push(("Permissions-Policy", generate_permissions_policy()));

    if let Some(user_agent) = headers.get("User-Agent") {
        if let Ok(ua) = user_agent.to_str() {
            if ua.contains("msie") {
                sugar.push(("X-UA-Compatible", String::from("IE=edge,chrome=1")));
                sugar.push(("X-XSS-Protection", String::from("1; mode=block")));
            }
        }
    }

    for (key, value) in sugar {
        if let Ok(v) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(key, v);
        }
    }

    Ok(response)
}

const PERMISSIONS_POLICY: [&str; 9] = [
    "accelerometer=()",
    "camera=()",
    "geolocation=()",
    "gyroscope=()",
    "magnetometer=()",
    "microphone=()",
    "payment=()",
    "usb=()",
    "interest-cohort=()",
];

fn generate_permissions_policy() -> String {
    PERMISSIONS_POLICY.join(",")
}

pub async fn csp(
    State(state): State<Arc<runtime::AppState>>,
    request: Request,
    next: Next,
) -> Result<impl IntoResponse, Response> {
    let mut response = next.run(request).await;
    let static_domain = state.config.static_domain.clone();
    let s3_bucket_url = state.config.s3_bucket_url.clone();

    // FIXME: This is kind of messy, but it works for now
    let policy = vec![
        "default-src 'none'".to_string(),
        format!("connect-src 'self' data: {}", s3_bucket_url),
        "form-action 'self'".to_string(),
        "frame-ancestors 'none'".to_string(),
        format!(
            "frame-src blob: {} https://challenges.cloudflare.com",
            s3_bucket_url
        ),
        format!("img-src data: {}", static_domain),
        format!(
            "script-src {} https://challenges.cloudflare.com https://static.cloudflareinsights.com 'sha256-Kh7z5uN5f6WzJriXlPY/hfklAtevSrublssQEZyvSck='",
            static_domain
        ),
        format!("style-src 'unsafe-inline' {}", static_domain),
        "upgrade-insecure-requests".to_string(),
    ];

    if let Ok(csp_header) = HeaderValue::from_str(&policy.join("; ").to_string()) {
        response
            .headers_mut()
            .insert("Content-Security-Policy", csp_header);
    }

    Ok(response)
}

pub fn not_found_response() -> Response {
    let template = templates::NotFoundTemplate {};
    (StatusCode::NOT_FOUND, templates::HtmlTemplate(template)).into_response()
}

// Compress content using brotli, returning the compressed content and the content encoding
pub async fn compress(content: &str, s3_content: &mut Vec<u8>, destination: &ValidDestination) -> Result<String, PastebinError> {
    s3_content.clear();

    // Avoid compression if the content is too small
    if content.len() < 1024 {
        s3_content.extend_from_slice(content.as_bytes());
        return Ok("identity".to_string());
    }

    // Avoid compression if the destination is GDrive
    if destination == &ValidDestination::GDrive {
        s3_content.extend_from_slice(content.as_bytes());
        return Ok("identity".to_string());
    }

    // Brotli is pure CPU work and a big paste can keep a thread busy for a while.
    // Run directly on the async runtime, that would stall every other request
    // (and /health) on the same worker. block_in_place tells the runtime to move
    // its other tasks to another thread first. We use it instead of spawn_blocking
    // because it can borrow `content`, so we don't copy up to 32MB just to hand
    // it over. (It needs the multi-threaded runtime, which #[tokio::main] gives us.)
    tokio::task::block_in_place(|| brotli_compress(content, s3_content))?;

    Ok("br".to_string())
}

fn brotli_compress(content: &str, out: &mut Vec<u8>) -> Result<(), PastebinError> {
    let mut encoder = CompressorWriter::new(out, 4096, 6, 22);
    if let Err(err) = encoder.write_all(content.as_bytes()) {
        error!("Failed to write compressed content: {}", err);
        return Err(PastebinError::Internal(err.to_string()));
    };

    if let Err(err) = encoder.flush() {
        error!("Failed to flush compress content: {}", err);
        return Err(PastebinError::Internal(err.to_string()));
    };

    // The encoder finishes the brotli stream when it's dropped here, so the
    // output is complete by the time we return.
    Ok(())
}

pub fn get_cookie_name(state: &Arc<runtime::AppState>, name: &str) -> String {
    if state.config.cookie_secure {
        format!("__Secure-{}", name)
    } else {
        name.to_string()
    }
}

pub fn get_cookie_samesite(state: &Arc<runtime::AppState>) -> SameSite {
    if state.config.cookie_secure {
        SameSite::Strict
    } else {
        SameSite::Lax
    }
}

/// How long a browser stays signed in. The clock restarts on every request that
/// comes with the cookie (see `refresh_auth_cookie`), so in practice it's 180
/// days since the last visit.
const AUTH_COOKIE_LIFETIME_DAYS: i64 = 180;

pub fn build_auth_cookie<'a>(state: &Arc<runtime::AppState>, value: String) -> Cookie<'a> {
    // FIXME: This should be SameSite::Strict, but it breaks the OAuth flow
    let mut cookie = build_app_cookie(state, "_app_session".to_string(), value, SameSite::Lax);
    // Without a Max-Age this is a session cookie, which browsers throw away when
    // they close. Only the login cookie gets one: the others are meant to be
    // short lived.
    cookie.set_max_age(Duration::days(AUTH_COOKIE_LIFETIME_DAYS));
    cookie
}

/// Keeps people signed in for as long as they keep coming back: a request that
/// carries a valid `_app_session` cookie gets the same cookie back with a fresh
/// lifetime.
///
/// This runs *before* the handler on purpose. Handlers that sign someone in or
/// out set or remove the cookie themselves, and whatever they do replaces what
/// we put here. Running afterwards would bring a signed out browser right back.
pub async fn refresh_auth_cookie(
    State(state): State<Arc<runtime::AppState>>,
    cookies: Cookies,
    request: Request,
    next: Next,
) -> Response {
    renew_auth_cookie(&state, &cookies);
    next.run(request).await
}

fn renew_auth_cookie(state: &Arc<runtime::AppState>, cookies: &Cookies) {
    let cookies = cookies.private(&state.cookie_key);
    // `get` only gives the cookie back if it decrypts, so forged or stale ones
    // (say, from before the key changed) are left alone and nothing is issued.
    let Some(current) = cookies.get(get_cookie_name(state, "_app_session").as_str()) else {
        return;
    };
    if current.value().is_empty() {
        return;
    }
    cookies.add(build_auth_cookie(state, current.value().to_string()));
}

pub fn build_app_cookie<'a>(state: &Arc<runtime::AppState>, name: String, value: String, same_site: SameSite) -> Cookie<'a> {
    Cookie::build((get_cookie_name(state, &name), value))
        .path("/pastebin/")
        .http_only(true)
        .secure(state.config.cookie_secure)
        .same_site(same_site)
        .into()
}

pub fn get_user_id(
    state: &Arc<runtime::AppState>,
    cookies: &Cookies,
) -> (Option<String>, Option<String>) {
    let cookies = cookies.private(&state.cookie_key);
    let session_id = cookies.get(get_cookie_name(state, "_app_session").as_str());
    if let Some(session_id) = session_id {
        let session_id = session_id.value().to_string();
        let parts = session_id.split("-ADA-").collect::<Vec<&str>>();
        let user_id = parts.first().map(|s| {
            if !s.starts_with("sha256-") {
                // Hash user_id from legacy API key
                format!("sha256-{}", hex::encode(Sha256::digest(s)))
            } else {
                s.to_string()
            }
        });
        let timestamp = parts.last().map(|s| s.to_string());
        return (user_id, timestamp);
    }

    (None, None)
}

/// Mints a fresh API token for a user.
///
/// A token has the same shape as a login session (`<user_id>-ADA-<timestamp>`),
/// encrypted with the app's cookie key, so `identify_user` can decrypt it and
/// find out who it belongs to. Every encryption uses a random nonce, so tokens
/// minted in the same second still differ from each other.
pub fn mint_api_token(state: &Arc<runtime::AppState>, user_id: &str) -> Option<String> {
    mint_api_token_with(
        &state.cookie_key,
        &get_cookie_name(state, "_app_session"),
        user_id,
        chrono::Utc::now().timestamp(),
    )
}

fn mint_api_token_with(
    key: &tower_cookies::Key,
    cookie_name: &str,
    user_id: &str,
    now: i64,
) -> Option<String> {
    let jar = Cookies::default();
    jar.private(key).add(Cookie::new(
        cookie_name.to_string(),
        format!("{}-ADA-{}", user_id, now),
    ));
    // Reading through the plain jar gives us the encrypted value.
    jar.get(cookie_name).map(|c| c.value().to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn minted_tokens_decrypt_to_the_same_user() {
        let key = tower_cookies::Key::generate();
        let name = "__Secure-_app_session";
        let user_id = format!("sha256-{}", "ab".repeat(32));

        let token = mint_api_token_with(&key, name, &user_id, 1_700_000_000).unwrap();
        assert!(!token.contains("-ADA-"), "token should be encrypted");

        // This is what identify_user does with a Bearer token.
        let jar = Cookies::default();
        jar.add(Cookie::new(name.to_string(), token));
        let value = jar.private(&key).get(name).unwrap().value().to_string();
        assert_eq!(value, format!("{}-ADA-1700000000", user_id));
    }

    #[test]
    fn minted_tokens_are_unique_and_tied_to_the_key() {
        let key = tower_cookies::Key::generate();
        let name = "_app_session";

        let a = mint_api_token_with(&key, name, "sha256-x", 1).unwrap();
        let b = mint_api_token_with(&key, name, "sha256-x", 1).unwrap();
        assert_ne!(a, b);

        // A different key can't read it.
        let jar = Cookies::default();
        jar.add(Cookie::new(name.to_string(), a));
        assert!(jar.private(&tower_cookies::Key::generate()).get(name).is_none());
    }

    // compress() uses block_in_place, which needs the multi-threaded runtime
    // (the same one #[tokio::main] gives the real app).
    #[tokio::test(flavor = "multi_thread")]
    async fn compress_round_trips_through_brotli() {
        let content = "The quick brown fox \u{1F98A} jumps over the lazy dog.\n".repeat(5000);
        let mut out = Vec::new();

        let encoding = compress(&content, &mut out, &ValidDestination::DataStore)
            .await
            .unwrap();

        assert_eq!(encoding, "br");
        assert!(out.len() < content.len() / 10, "should compress well");

        let mut decoded = String::new();
        brotli::Decompressor::new(out.as_slice(), 4096)
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, content);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tiny_pastes_and_drive_uploads_stay_uncompressed() {
        let mut out = Vec::new();
        let encoding = compress("meow", &mut out, &ValidDestination::DataStore).await.unwrap();
        assert_eq!((encoding.as_str(), out.as_slice()), ("identity", b"meow".as_slice()));

        let big = "meow ".repeat(1000);
        let encoding = compress(&big, &mut out, &ValidDestination::GDrive).await.unwrap();
        assert_eq!((encoding.as_str(), out.as_slice()), ("identity", big.as_bytes()));
    }

    // --- Staying signed in ---------------------------------------------------
    //
    // These go through a real router with the cookie layer and the real `logout`
    // handler, because what matters is what the browser ends up being told.

    use crate::config::{AppConfig, OauthConfig};
    use axum::{
        body::Body,
        http::header::{COOKIE, SET_COOKIE},
        middleware,
        routing::{get, post},
        Router,
    };
    use tower::ServiceExt;
    use tower_cookies::CookieManagerLayer;

    const SIX_MONTHS: Duration = Duration::days(180);

    /// An app state that never touches the network or the database, for tests
    /// that go through a router.
    pub(crate) fn test_state(secure: bool) -> Arc<runtime::AppState> {
        let oauth = || OauthConfig {
            auth_url: String::new(),
            token_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_url: String::new(),
            scopes: String::new(),
        };
        Arc::new(runtime::AppState {
            config: AppConfig {
                allowed_domains: vec![],
                static_domain: String::new(),
                bind_addr: String::new(),
                port: 0,
                recaptcha_key: String::new(),
                recaptcha_secret: String::new(),
                recaptcha_enabled: false,
                cloudflare_api_key: String::new(),
                cloudflare_purge_url: String::new(),
                cloudflare_enabled: false,
                cookie_key: String::new(),
                cookie_salt: String::new(),
                cookie_secure: secure,
                update_views_interval: 0,
                cleanup_dry_run: true,
                cleanup_space_dry_run: true,
                cleanup_max_bytes: 0,
                s3_bucket_url: String::new(),
                s3_bucket: String::new(),
                s3_prefix: String::new(),
                aws_region: String::new(),
                aws_access_key_id: String::new(),
                aws_secret_access_key: String::new(),
                aws_endpoint: String::new(),
                discord_oauth: oauth(),
                drive_oauth: oauth(),
            },
            cookie_key: tower_cookies::Key::generate(),
            // Never connects: none of these routes touch the database.
            db: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://nobody@localhost/nothing")
                .unwrap(),
        })
    }

    /// Stands in for signing in: sets a brand new login, like `discord::finish`.
    async fn sign_in_as_someone_else(
        State(state): State<Arc<runtime::AppState>>,
        cookies: Cookies,
    ) -> &'static str {
        let cookies = cookies.private(&state.cookie_key);
        cookies.add(build_auth_cookie(&state, "sha256-new-ADA-2".to_string()));
        "ok"
    }

    fn app(state: &Arc<runtime::AppState>) -> Router {
        Router::new()
            .route("/page", get(|| async { "hi" }))
            .route("/logout", post(crate::logout))
            .route("/sign-in", get(sign_in_as_someone_else))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                refresh_auth_cookie,
            ))
            .layer(CookieManagerLayer::new())
            .with_state(state.clone())
    }

    /// The `Cookie` header a browser sends back for a login of `plain`.
    fn browser_cookie(state: &Arc<runtime::AppState>, plain: &str) -> String {
        let name = get_cookie_name(state, "_app_session");
        // A login is "<user>-ADA-<timestamp>" encrypted with the cookie key;
        // minting one here (timestamp 1) is the same thing sign in does.
        let value = mint_api_token_with(&state.cookie_key, &name, plain, 1).unwrap();
        Cookie::new(name, value).encoded().to_string()
    }

    async fn visit(
        state: &Arc<runtime::AppState>,
        method: &str,
        path: &str,
        cookie_header: Option<String>,
    ) -> Vec<Cookie<'static>> {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(header) = cookie_header {
            request = request.header(COOKIE, header);
        }
        let response = app(state)
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();

        response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .map(|v| Cookie::parse_encoded(v.to_str().unwrap().to_string()).unwrap())
            .collect()
    }

    /// What a login cookie says, as the app reads it.
    fn login_of(state: &Arc<runtime::AppState>, set: &Cookie<'static>) -> Option<String> {
        let jar = Cookies::default();
        jar.add(set.clone());
        jar.private(&state.cookie_key)
            .get(set.name())
            .map(|c| c.value().to_string())
    }

    #[tokio::test]
    async fn the_login_cookie_survives_closing_the_browser() {
        let state = test_state(true);
        let cookie = build_auth_cookie(&state, "sha256-x-ADA-1".to_string());
        assert_eq!(cookie.max_age(), Some(SIX_MONTHS));
    }

    #[tokio::test]
    async fn other_app_cookies_stay_session_only() {
        // The Google Drive token is deliberately short lived.
        let state = test_state(true);
        let cookie = build_app_cookie(&state, "_drive_token".to_string(), "t".to_string(), SameSite::Lax);
        assert_eq!(cookie.max_age(), None);
    }

    #[tokio::test]
    async fn a_visit_with_a_login_renews_it() {
        let state = test_state(true);
        let header = browser_cookie(&state, "sha256-me");

        let set = visit(&state, "GET", "/page", Some(header)).await;

        assert_eq!(set.len(), 1, "exactly one cookie should come back");
        let renewed = &set[0];
        assert_eq!(renewed.name(), "__Secure-_app_session");
        assert_eq!(renewed.max_age(), Some(SIX_MONTHS));
        assert_eq!(login_of(&state, renewed).as_deref(), Some("sha256-me-ADA-1"));
        // Same flags as at sign in.
        assert_eq!(renewed.path(), Some("/pastebin/"));
        assert_eq!(renewed.http_only(), Some(true));
        assert_eq!(renewed.secure(), Some(true));
        assert_eq!(renewed.same_site(), Some(SameSite::Lax));
    }

    #[tokio::test]
    async fn renewing_works_without_the_secure_prefix_too() {
        let state = test_state(false);
        let header = browser_cookie(&state, "sha256-me");

        let set = visit(&state, "GET", "/page", Some(header)).await;

        assert_eq!(set.len(), 1);
        assert_eq!(set[0].name(), "_app_session");
        assert_eq!(set[0].max_age(), Some(SIX_MONTHS));
    }

    #[tokio::test]
    async fn visitors_without_a_login_are_left_alone() {
        let state = test_state(true);
        assert!(visit(&state, "GET", "/page", None).await.is_empty());
    }

    #[tokio::test]
    async fn junk_and_foreign_logins_are_not_renewed() {
        let state = test_state(true);

        let junk = "__Secure-_app_session=not-a-real-login".to_string();
        assert!(visit(&state, "GET", "/page", Some(junk)).await.is_empty());

        // A login made with some other key (say, from before the key changed).
        let other = test_state(true);
        let foreign = browser_cookie(&other, "sha256-me");
        assert!(visit(&state, "GET", "/page", Some(foreign)).await.is_empty());
    }

    #[tokio::test]
    async fn signing_out_is_not_undone_by_the_renewal() {
        let state = test_state(true);
        let header = browser_cookie(&state, "sha256-me");

        let set = visit(&state, "POST", "/logout", Some(header)).await;

        assert_eq!(set.len(), 1, "only the removal should come back");
        assert_eq!(set[0].name(), "__Secure-_app_session");
        assert_eq!(set[0].max_age(), Some(Duration::ZERO));
        assert_eq!(set[0].value(), "");
    }

    #[tokio::test]
    async fn signing_in_as_someone_else_replaces_the_renewal() {
        let state = test_state(true);
        let header = browser_cookie(&state, "sha256-old");

        let set = visit(&state, "GET", "/sign-in", Some(header)).await;

        assert_eq!(set.len(), 1);
        assert_eq!(login_of(&state, &set[0]).as_deref(), Some("sha256-new-ADA-2"));
        assert_eq!(set[0].max_age(), Some(SIX_MONTHS));
    }
}
