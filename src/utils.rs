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
use tower_cookies::{cookie::SameSite, Cookie, Cookies};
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

pub fn build_auth_cookie<'a>(state: &Arc<runtime::AppState>, value: String) -> Cookie<'a> {
    // FIXME: This should be SameSite::Strict, but it breaks the OAuth flow
    build_app_cookie(state, "_app_session".to_string(), value, SameSite::Lax)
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
mod tests {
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
}
