use crate::{runtime, utils};
use std::collections::VecDeque;
use std::sync::Arc;
use tower_cookies::{Cookie, Cookies};

/// How many of a browser's most recent pastes `_pb_session` remembers.
pub const MAX_SESSION_PASTES: usize = 10;

pub fn update_session(state: &Arc<runtime::AppState>, cookies: &Cookies, paste_id: &str) {
    let mut paste_ids = get_session(state, cookies);

    paste_ids.push_back(paste_id.to_owned());
    if paste_ids.len() > MAX_SESSION_PASTES {
        paste_ids.pop_front();
    }

    let paste_ids = serde_json::to_string(&paste_ids).unwrap();

    let cookies = cookies.private(&state.cookie_key);
    cookies.add(
        Cookie::build((utils::get_cookie_name(state, "_pb_session"), paste_ids))
            .path("/pastebin/")
            .http_only(true)
            .secure(state.config.cookie_secure)
            .same_site(utils::get_cookie_samesite(state))
            .into(),
    );
}

/// The ids of the pastes made from this browser, oldest first.
pub fn get_session(state: &Arc<runtime::AppState>, cookies: &Cookies) -> VecDeque<String> {
    let cookies = cookies.private(&state.cookie_key);
    let session = cookies.get(utils::get_cookie_name(state, "_pb_session").as_str());

    let paste_ids = match session {
        Some(pids) => {
            let session: VecDeque<String> = serde_json::from_str(pids.value()).unwrap_or_default();
            session
        }
        None => VecDeque::new(),
    };
    paste_ids
}

pub fn is_paste_in_session(
    state: &Arc<runtime::AppState>,
    cookies: &Cookies,
    paste_id: &str,
) -> bool {
    let paste_ids = get_session(state, cookies);
    paste_ids.contains(&paste_id.to_owned())
}
