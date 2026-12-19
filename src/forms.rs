use crate::paste::PasteFormat;
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ValidDestination {
    DataStore,
    GDrive,
}

#[derive(Deserialize)]
pub struct PasteForm {
    pub csrf_token: String,
    pub token: String,

    pub content: String,
    pub title: Option<String>,
    pub tags: Option<String>,
    pub format: PasteFormat,
    pub destination: ValidDestination,

    pub encrypted: bool,
}

#[derive(Deserialize)]
pub struct PasteEditForm {
    pub csrf_token: String,

    pub title: Option<String>,
    pub tags: Option<String>,
}

#[derive(Deserialize)]
pub struct PasteDeleteForm {
    pub csrf_token: String,
}

#[derive(Deserialize)]
pub struct RegenerateTokenForm {
    pub csrf_token: String,
}

#[derive(Deserialize)]
pub struct PasteAPIForm {
    pub content: String,
    pub title: Option<String>,
    pub tags: Option<String>,
    pub format: PasteFormat,
}

/// What the claim form on My Pastes sends: a CSRF token and one `paste_id` for
/// every ticked box.
///
/// Forms are read with serde_urlencoded, which can't gather a repeated key into
/// a Vec field, so the body is read as a list of pairs and sorted out here.
pub struct ClaimForm {
    pub csrf_token: String,
    pub paste_ids: Vec<String>,
}

impl ClaimForm {
    /// None when there's no CSRF token at all.
    pub fn from_pairs(pairs: Vec<(String, String)>) -> Option<Self> {
        let mut csrf_token = None;
        let mut paste_ids = Vec::new();

        for (key, value) in pairs {
            match key.as_str() {
                "csrf_token" => {
                    csrf_token.get_or_insert(value);
                }
                "paste_id" => paste_ids.push(value),
                _ => {}
            }
        }

        Some(ClaimForm {
            csrf_token: csrf_token?,
            paste_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    // The handler reads the body with axum's own Form extractor, so check that it
    // really keeps every repeated paste_id (and doesn't stop at the first, or
    // fail) before relying on it.
    #[tokio::test]
    async fn axum_reads_a_form_with_repeated_paste_ids() {
        use axum::body::Body;
        use axum::extract::{Form, FromRequest, Request};
        use axum::http::header::CONTENT_TYPE;

        let request = Request::builder()
            .method("POST")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("csrf_token=tok%2Babc&paste_id=a1&paste_id=b2&paste_id=c3"))
            .unwrap();

        let Form(pairs) = Form::<Vec<(String, String)>>::from_request(request, &())
            .await
            .unwrap();
        let form = ClaimForm::from_pairs(pairs).unwrap();

        assert_eq!(form.csrf_token, "tok+abc");
        assert_eq!(form.paste_ids, vec!["a1", "b2", "c3"]);
    }

    #[test]
    fn claim_form_gathers_every_ticked_paste() {
        let form = ClaimForm::from_pairs(pairs(&[
            ("csrf_token", "tok"),
            ("paste_id", "a"),
            ("paste_id", "b"),
            ("unrelated", "x"),
        ]))
        .unwrap();

        assert_eq!(form.csrf_token, "tok");
        assert_eq!(form.paste_ids, vec!["a", "b"]);
    }

    #[test]
    fn claim_form_with_nothing_ticked_is_fine() {
        let form = ClaimForm::from_pairs(pairs(&[("csrf_token", "tok")])).unwrap();
        assert!(form.paste_ids.is_empty());
    }

    #[test]
    fn claim_form_needs_a_csrf_token() {
        assert!(ClaimForm::from_pairs(pairs(&[("paste_id", "a")])).is_none());
    }
}
