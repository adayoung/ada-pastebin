use crate::config;
use crate::errors::PastebinError;
use crate::runtime;
use crate::utils;
use axum::http::{header::REFERER, HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect};
use oauth2::{
    basic::{BasicClient, BasicTokenType},
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EmptyExtraTokenFields,
    EndpointNotSet, EndpointSet, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
    StandardTokenResponse, TokenUrl,
};
use std::sync::Arc;
use std::sync::OnceLock;
use tower_cookies::{cookie::SameSite, Cookie, Cookies, PrivateCookies};

pub fn init_oauth_client(
    config: &config::OauthConfig,
    oauth_client: &OnceLock<
        BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>,
    >,
) {
    let auth_url = AuthUrl::new(config.auth_url.clone()).expect("Invalid auth URL");
    let token_url = TokenUrl::new(config.token_url.clone()).expect("Invalid token URL");
    let redirect_url = RedirectUrl::new(config.redirect_url.clone()).expect("Invalid redirect URL");

    let client = BasicClient::new(ClientId::new(config.client_id.clone()))
        .set_client_secret(ClientSecret::new(config.client_secret.clone()))
        .set_auth_uri(auth_url)
        .set_token_uri(token_url)
        .set_redirect_uri(redirect_url);

    oauth_client.set(client).unwrap();
}

fn build_cookie<'a>(
    state: &Arc<runtime::AppState>,
    name: String,
    value: String,
    path: String,
) -> Cookie<'a> {
    Cookie::build((utils::get_cookie_name(state, name.as_str()), value))
        .path(path)
        .http_only(true)
        .secure(state.config.cookie_secure)
        .same_site(SameSite::Lax) // This can't be Strict because of the redirect from oauth provider
        .into()
}

pub fn init(
    state: &Arc<runtime::AppState>,
    client: &BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>,
    cookies: &Cookies,
    name: &str,
    scopes: &str,
    cookie_path: &str,
) -> impl IntoResponse {
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();

    // Stuff the PKCE verifier into the cookie!
    let cookies = cookies.private(&state.cookie_key);
    cookies.add(build_cookie(
        state,
        format!("{}-pkce", name),
        pkce_verifier.secret().clone(),
        cookie_path.to_string(),
    ));

    let (auth_url, csrf_token) = client
        .authorize_url(CsrfToken::new_random)
        .add_scope(Scope::new(scopes.to_string()))
        .set_pkce_challenge(pkce_challenge)
        .url();

    // Stuff the CSRF token into the cookie!
    cookies.add(build_cookie(
        state,
        format!("{}-csrf", name),
        csrf_token.secret().clone(),
        cookie_path.to_string(),
    ));

    Redirect::to(auth_url.as_str())
}

pub async fn finish(
    state: &Arc<runtime::AppState>,
    client: &BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>,
    cookies: &Cookies,
    name: &str,
    code: &str,
    csrf_state_param: &str,
    cookie_path: &str,
) -> Result<StandardTokenResponse<EmptyExtraTokenFields, BasicTokenType>, PastebinError> {
    let csrf_cookie = utils::get_cookie_name(state, format!("{}-csrf", name).as_str());
    let pkce_cookie = utils::get_cookie_name(state, format!("{}-pkce", name).as_str());

    let cookies = cookies.private(&state.cookie_key);
    let pkce_challenge_secret = cookies.get(pkce_cookie.as_str());
    let csrf_token_secret = cookies.get(csrf_cookie.as_str());

    if pkce_challenge_secret.is_none() || csrf_token_secret.is_none() {
        return Err(PastebinError::Validation(
            "Missing cookies! Where are teh cookies?!".to_string(),
        ));
    }

    let csrf_token_secret = csrf_token_secret.unwrap().value().to_string();
    if csrf_token_secret != csrf_state_param {
        return Err(PastebinError::Auth("CSRF token mismatch!".to_string()));
    }

    // Reconstruct the PKCE verifier!
    let pkce_verifier = PkceCodeVerifier::new(pkce_challenge_secret.unwrap().value().to_string());

    // Nom nom nom!
    clear_cookies(state, name, cookie_path, cookies);

    let http_client = oauth2::reqwest::Client::builder()
        // Following redirects opens the client up to SSRF vulnerabilities.
        .redirect(oauth2::reqwest::redirect::Policy::none())
        .build()
        .expect("Client should build");

    // Let's exchange code for token!
    match client
        .exchange_code(AuthorizationCode::new(code.to_string()))
        .set_pkce_verifier(pkce_verifier)
        .request_async(&http_client)
        .await
    {
        Ok(token) => Ok(token),
        Err(err) => {

            Err(PastebinError::ExternalService(format!("{}", err)))
        }
    }
}

/// Longest `next` we'll remember: plenty for a page and its query string.
const MAX_NEXT_LEN: usize = 200;

/// Checks that `next` is a place on this site that we're happy to send someone
/// back to after they sign in, and returns it if so.
///
/// It has to start with `/pastebin/`, which keeps it on our own origin: no
/// scheme, no `//host`, no backslash tricks. The auth routes themselves are out
/// too, so signing in can't bounce someone straight back into signing in.
/// Anything with control characters, spaces, non-ASCII, a `:` or a `..` is
/// turned down rather than cleaned up.
pub fn safe_next_path(next: &str) -> Option<String> {
    let ok = next.len() <= MAX_NEXT_LEN
        && next.starts_with("/pastebin/")
        && !next.starts_with("/pastebin/auth/")
        && next.chars().all(|c| c.is_ascii_graphic())
        && !next.contains(['\\', ':'])
        && !next.contains("..");

    ok.then(|| next.to_string())
}

/// Works out where a visitor was when they clicked a sign in link, from the
/// `Referer` header: the path and query of the page they came from.
///
/// Browsers send the full address of a same-site page with our
/// `Referrer-Policy` (strict-origin-when-cross-origin), so every page's
/// "Sign In" link works without each page having to say where it is.
///
/// Only the path and query are used, never the host. The result is always a
/// path on this site (and has to pass `safe_next_path`), so a link from
/// somewhere else can't send anyone off site, and a missing or stripped
/// header just means the visitor lands on the home page like before.
pub fn next_from_referer(headers: &HeaderMap) -> Option<String> {
    let referer = headers.get(REFERER)?.to_str().ok()?;
    let uri: Uri = referer.parse().ok()?;
    safe_next_path(uri.path_and_query()?.as_str())
}

/// Where to send someone after they sign out: the page they were on, worked out
/// the same way as for signing in.
///
/// My Pastes is left out. Signed out visitors are sent straight to sign in
/// from there, so going back would only bounce them to Discord right after
/// they chose to leave. They land on the home page instead.
pub fn next_after_sign_out(headers: &HeaderMap) -> Option<String> {
    next_from_referer(headers).filter(|next| {
        let path = next.split('?').next().unwrap_or(next);
        path != "/pastebin/mypastes"
    })
}

/// Where to send someone after they sign in: an explicit `next` when the link
/// gives one (the My Pastes redirect does, since a redirect hides the page the
/// visitor really came from), otherwise the page they clicked from.
pub fn next_for_sign_in(explicit: Option<&str>, headers: &HeaderMap) -> Option<String> {
    explicit
        .and_then(safe_next_path)
        .or_else(|| next_from_referer(headers))
}

/// Remembers where to send the visitor once they've signed in, in a short-lived
/// cookie next to the PKCE and CSRF ones. Without a usable `next` it clears any
/// leftover from an earlier sign in attempt that was never finished.
pub fn store_next(
    state: &Arc<runtime::AppState>,
    cookies: &Cookies,
    name: &str,
    next: Option<&str>,
    cookie_path: &str,
) {
    let cookies = cookies.private(&state.cookie_key);
    let cookie_name = format!("{}-next", name);

    match next.and_then(safe_next_path) {
        Some(next) => cookies.add(build_cookie(
            state,
            cookie_name,
            next,
            cookie_path.to_string(),
        )),
        None => cookies.remove(build_cookie(
            state,
            cookie_name,
            "".to_string(),
            cookie_path.to_string(),
        )),
    }
}

/// Picks up (and clears) the place stored by `store_next`. The cookie is
/// encrypted, but the path is checked again anyway.
pub fn take_next(
    state: &Arc<runtime::AppState>,
    cookies: &Cookies,
    name: &str,
    cookie_path: &str,
) -> Option<String> {
    let cookies = cookies.private(&state.cookie_key);
    let cookie_name = format!("{}-next", name);

    let next = cookies
        .get(utils::get_cookie_name(state, cookie_name.as_str()).as_str())
        .and_then(|cookie| safe_next_path(cookie.value()));

    cookies.remove(build_cookie(
        state,
        cookie_name,
        "".to_string(),
        cookie_path.to_string(),
    ));

    next
}

fn clear_cookies(
    state: &Arc<runtime::AppState>,
    name: &str,
    cookie_path: &str,
    cookies: PrivateCookies,
) {
    cookies.remove(build_cookie(
        state,
        format!("{}-csrf", name),
        "".to_string(),
        cookie_path.to_string(),
    ));

    cookies.remove(build_cookie(
        state,
        format!("{}-pkce", name),
        "".to_string(),
        cookie_path.to_string(),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn next_accepts_pages_on_this_site() {
        for next in [
            "/pastebin/",
            "/pastebin/mypastes",
            "/pastebin/mypastes?page=2&tags=rust&title=hello%20world",
            "/pastebin/AbC123",
            "/pastebin/api",
        ] {
            assert_eq!(safe_next_path(next), Some(next.to_string()), "{next}");
        }
    }

    #[test]
    fn next_turns_down_anywhere_else() {
        let too_long = format!("/pastebin/{}", "a".repeat(MAX_NEXT_LEN));

        for next in [
            "",
            "mypastes",
            "/",
            "/elsewhere",
            "/pastebin",
            "/pastebinx",
            "//evil.example/pastebin/",
            "https://evil.example/pastebin/",
            "/pastebin/https://evil.example",
            "/pastebin/..%2f",
            "/pastebin/../admin",
            "/pastebin/a\\b",
            "/pastebin/a b",
            "/pastebin/a\r\nSet-Cookie: x=y",
            "/pastebin/caf\u{e9}",
            too_long.as_str(),
        ] {
            assert_eq!(safe_next_path(next), None, "{next:?}");
        }
    }

    fn referer(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(REFERER, HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn referer_gives_back_the_page_the_visitor_was_on() {
        for (referer_value, expected) in [
            ("https://paste.example/pastebin/", "/pastebin/"),
            ("https://paste.example/pastebin/about", "/pastebin/about"),
            ("https://paste.example/pastebin/AbC123", "/pastebin/AbC123"),
            ("https://paste.example/pastebin/api/v1/about", "/pastebin/api/v1/about"),
            (
                "https://paste.example/pastebin/search/?tags=rust%20web",
                "/pastebin/search/?tags=rust%20web",
            ),
            ("http://localhost:2024/pastebin/mypastes?page=2", "/pastebin/mypastes?page=2"),
        ] {
            assert_eq!(
                next_from_referer(&referer(referer_value)),
                Some(expected.to_string()),
                "{referer_value}"
            );
        }
    }

    #[test]
    fn referer_is_ignored_when_it_isnt_a_usable_page() {
        assert_eq!(next_from_referer(&HeaderMap::new()), None, "no header");

        for referer_value in [
            // Only the origin (what cross-site visitors send), or nothing useful.
            "https://other.example/",
            "https://other.example",
            "https://paste.example/pastebin",
            "https://paste.example/elsewhere",
            // Sign in pages, so it can't loop.
            "https://paste.example/pastebin/auth/discord/start",
            // Tricks to get off the site.
            "https://paste.example//evil.example/pastebin/",
            "https://paste.example/pastebin/..%2f",
            // Not addresses at all.
            "not a url",
            "",
        ] {
            assert_eq!(next_from_referer(&referer(referer_value)), None, "{referer_value:?}");
        }
    }

    #[test]
    fn sign_out_goes_back_to_the_page_they_were_on() {
        for (referer_value, expected) in [
            ("https://paste.example/pastebin/AbC123", "/pastebin/AbC123"),
            ("https://paste.example/pastebin/about", "/pastebin/about"),
            ("https://paste.example/pastebin/search/?tags=rust", "/pastebin/search/?tags=rust"),
            // Only the My Pastes page itself is special, not pages that look like it.
            ("https://paste.example/pastebin/mypastes2", "/pastebin/mypastes2"),
        ] {
            assert_eq!(
                next_after_sign_out(&referer(referer_value)),
                Some(expected.to_string()),
                "{referer_value}"
            );
        }
    }

    #[test]
    fn sign_out_skips_pages_that_would_send_them_straight_back_to_sign_in() {
        for referer_value in [
            "https://paste.example/pastebin/mypastes",
            "https://paste.example/pastebin/mypastes?page=2",
            "https://paste.example/pastebin/mypastes?title=a%20b&page=3",
            // And the same things next_from_referer already turns down.
            "https://paste.example/pastebin/auth/discord/start",
            "https://paste.example//evil.example/pastebin/",
        ] {
            assert_eq!(next_after_sign_out(&referer(referer_value)), None, "{referer_value}");
        }

        assert_eq!(next_after_sign_out(&HeaderMap::new()), None, "no header");
    }

    #[test]
    fn sign_in_prefers_next_over_the_referer() {
        let headers = referer("https://paste.example/pastebin/about");

        assert_eq!(
            next_for_sign_in(Some("/pastebin/mypastes"), &headers),
            Some("/pastebin/mypastes".to_string())
        );
        // No next: the page they clicked from.
        assert_eq!(next_for_sign_in(None, &headers), Some("/pastebin/about".to_string()));
        // A next that isn't allowed doesn't block the fallback, and never gets used.
        assert_eq!(
            next_for_sign_in(Some("https://evil.example/"), &headers),
            Some("/pastebin/about".to_string())
        );
        // Nothing usable anywhere: the home page, which is the default.
        assert_eq!(next_for_sign_in(Some("//evil.example"), &HeaderMap::new()), None);
    }

    #[test]
    fn next_keeps_sign_in_from_looping() {
        for next in [
            "/pastebin/auth/discord/start",
            "/pastebin/auth/discord/finish",
            "/pastebin/auth/logout",
        ] {
            assert_eq!(safe_next_path(next), None, "{next}");
        }
    }
}
