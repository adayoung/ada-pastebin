use crate::{runtime, utils};
use std::collections::VecDeque;
use std::sync::Arc;
use tower_cookies::cookie::SameSite;
use tower_cookies::{Cookie, Cookies};

/// How many of a browser's most recent pastes `_pb_session` remembers.
pub const MAX_SESSION_PASTES: usize = 10;

/// The `_pb_session` cookie holding `value`.
///
/// Setting it and removing it both go through here: a browser only drops a
/// cookie whose name, path and flags match the one it stored.
fn build_session_cookie(state: &Arc<runtime::AppState>, value: String) -> Cookie<'static> {
    Cookie::build((utils::get_cookie_name(state, "_pb_session"), value))
        .path("/pastebin/")
        // Not HttpOnly, on purpose: static/js/unclaimed.js looks at whether this
        // cookie exists to decide if it should nudge people to claim their
        // pastes. All it can learn is that: the value is encrypted and signed by
        // the private jar, so the script can't read the ids in it, and changing
        // it only makes it unreadable to us. The page's CSP also keeps any script
        // we didn't ship from running.
        .secure(state.config.cookie_secure)
        // Lax, not Strict: signing in with Discord ends with a redirect chain
        // that starts on another site, and a browser holds Strict cookies back
        // all the way along it. Without this the My Pastes page we land on
        // couldn't see which pastes came from this browser. The routes that
        // change anything check CSRF tokens, and this cookie is only read for
        // listing pastes and for the ownership checks behind them.
        .same_site(SameSite::Lax)
        .into()
}

pub fn update_session(state: &Arc<runtime::AppState>, cookies: &Cookies, paste_id: &str) {
    let mut paste_ids = get_session(state, cookies);

    paste_ids.push_back(paste_id.to_owned());
    if paste_ids.len() > MAX_SESSION_PASTES {
        paste_ids.pop_front();
    }

    let paste_ids = serde_json::to_string(&paste_ids).unwrap();

    let cookies = cookies.private(&state.cookie_key);
    cookies.add(build_session_cookie(state, paste_ids));
}

/// Takes `claimed` out of the `_pb_session` cookie once those pastes belong to
/// an account, and removes the cookie when nothing is left.
///
/// The cookie is meant to hold only pastes nobody owns yet. Leaving claimed ones
/// behind would have the "you have unclaimed pastes" nudge keep showing up for
/// people who have nothing left to claim.
pub fn forget(state: &Arc<runtime::AppState>, cookies: &Cookies, claimed: &[String]) {
    let remembered = get_session(state, cookies);
    let remaining = without(&remembered, claimed);
    if remaining.len() == remembered.len() {
        return;
    }

    let cookies = cookies.private(&state.cookie_key);
    if remaining.is_empty() {
        cookies.remove(build_session_cookie(state, String::new()));
    } else {
        let remaining = serde_json::to_string(&remaining).unwrap();
        cookies.add(build_session_cookie(state, remaining));
    }
}

/// What `remembered` has left after taking `claimed` out, order kept.
fn without(remembered: &VecDeque<String>, claimed: &[String]) -> VecDeque<String> {
    remembered
        .iter()
        .filter(|id| !claimed.contains(id))
        .cloned()
        .collect()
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

/// Which of the pastes a form asks to claim really came from this browser.
///
/// The form can't be trusted on its own, so only ids that are also in the
/// `_pb_session` cookie get through. They keep the order the form gave them,
/// without repeats, and there are never more than the cookie holds.
pub fn claimable(submitted: &[String], remembered: &VecDeque<String>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in submitted {
        if remembered.contains(id) && !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    fn remembered(list: &[&str]) -> VecDeque<String> {
        ids(list).into()
    }

    #[test]
    fn claimable_keeps_what_the_browser_remembers() {
        let got = claimable(&ids(&["b", "a"]), &remembered(&["a", "b", "c"]));
        assert_eq!(got, ids(&["b", "a"]));
    }

    #[test]
    fn claimable_drops_pastes_this_browser_never_made() {
        // Someone else's paste id slipped into the form: it must not get through.
        let got = claimable(&ids(&["a", "stranger"]), &remembered(&["a", "b"]));
        assert_eq!(got, ids(&["a"]));
    }

    #[test]
    fn claimable_is_empty_without_a_cookie() {
        assert!(claimable(&ids(&["a", "b"]), &VecDeque::new()).is_empty());
    }

    #[test]
    fn claimable_is_empty_when_nothing_is_ticked() {
        assert!(claimable(&[], &remembered(&["a"])).is_empty());
    }

    #[test]
    fn claimable_ignores_repeats() {
        let got = claimable(&ids(&["a", "a", "b", "a"]), &remembered(&["a", "b"]));
        assert_eq!(got, ids(&["a", "b"]));
    }

    #[test]
    fn without_drops_only_what_was_claimed() {
        let got = without(&remembered(&["a", "b", "c"]), &ids(&["b"]));
        assert_eq!(got, remembered(&["a", "c"]));
    }

    #[test]
    fn without_keeps_the_order() {
        let got = without(&remembered(&["a", "b", "c", "d"]), &ids(&["d", "a"]));
        assert_eq!(got, remembered(&["b", "c"]));
    }

    #[test]
    fn without_ignores_ids_the_cookie_never_held() {
        let got = without(&remembered(&["a", "b"]), &ids(&["stranger"]));
        assert_eq!(got, remembered(&["a", "b"]));
    }

    #[test]
    fn without_is_empty_once_everything_is_claimed() {
        assert!(without(&remembered(&["a", "b"]), &ids(&["b", "a"])).is_empty());
    }

    #[test]
    fn claimable_never_exceeds_what_the_cookie_holds() {
        let flood: Vec<String> = (0..500).map(|n| format!("p{n}")).collect();
        let cookie: VecDeque<String> = flood.iter().take(MAX_SESSION_PASTES).cloned().collect();

        assert_eq!(claimable(&flood, &cookie).len(), MAX_SESSION_PASTES);
    }
}
