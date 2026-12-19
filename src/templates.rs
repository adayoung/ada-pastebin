use crate::paste::{Paste, SearchPaste};
use askama::Template;
use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response}
};
use tracing::error;

pub struct HtmlTemplate<T>(pub T);

impl<T> IntoResponse for HtmlTemplate<T>
where
    T: Template,
{
    fn into_response(self) -> Response {
        match self.0.render() {
            Ok(html) => Html(html).into_response(),
            Err(err) => {
                error!("Failed to render template. Error: {err}");
                (
                StatusCode::INTERNAL_SERVER_ERROR,
                "We failed to render a template D:",
            )
                .into_response()
            },
        }
    }
}

#[derive(Template)]
#[template(path = "404.html")]
pub struct NotFoundTemplate;

#[derive(Template)]
#[template(path = "base.html.j2")]
pub struct BaseTemplate {
    pub static_domain: String,
}

#[derive(Template)]
#[template(path = "about.html.j2")]
pub struct AboutTemplate {
    pub static_domain: String,
    pub user_id: Option<String>,
}

#[derive(Template)]
#[template(path = "pastebin.html.j2")]
pub struct PastebinTemplate {
    pub static_domain: String,
    pub recaptcha_key: String,
    pub csrf_token: String,
    pub user_id: Option<String>,
}

#[derive(Template)]
#[template(path = "paste.html.j2")]
pub struct PasteTemplate {
    pub static_domain: String,
    pub content_url: String,
    pub csrf_token: String,
    pub user_id: Option<String>,
    pub paste: Paste,
    pub views: i64,
    pub owned: bool,
}

#[derive(Template)]
#[template(path = "search.html.j2")]
pub struct SearchTemplate {
    pub static_domain: String,
    pub user_id: Option<String>,
}

#[derive(Template)]
#[template(path = "mypastes.html.j2")]
pub struct MyPastesTemplate {
    pub static_domain: String,
    /// Where paste content is kept, for the download buttons.
    pub s3_bucket_url: String,
    pub user_id: Option<String>,
    /// For the claim form and the edit and delete buttons.
    pub csrf_token: String,
    /// Anonymous pastes from this browser that a signed in user can claim.
    pub found: Vec<SearchPaste>,
    pub pastes: Vec<SearchPaste>,
    pub page: i64,
    pub pages: i64,
    pub total: i64,
    /// What was typed in the tag box, as is.
    pub tags: String,
    /// The same tags once cleaned up (see fix_tags). Pastes show these in the
    /// primary colour, like the tags that were searched for on the search page.
    pub active_tags: Vec<String>,
    pub title: String,
}

#[derive(Template)]
#[template(path = "api-about.html.j2")]
pub struct APIAboutTemplate {
    pub static_domain: String,
    pub user_id: Option<String>,
    pub api_key: String,
    pub csrf_token: String,
}

#[derive(Template)]
#[template(path = "gdrive.html.j2")]
pub struct GDriveTemplate {
    pub result: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paste::PasteFormat;
    use chrono::{TimeZone, Utc};

    fn paste(paste_id: &str, title: Option<&str>, tags: &[&str]) -> SearchPaste {
        SearchPaste {
            paste_id: paste_id.to_string(),
            title: title.map(str::to_string),
            tags: Some(tags.iter().map(|tag| tag.to_string()).collect()),
            format: PasteFormat::Html("html".to_string()),
            date: Utc.with_ymd_and_hms(2026, 12, 18, 14, 5, 9).unwrap(),
            views: 42,
            s3_key: format!("key-{paste_id}"),
            on_drive: false,
        }
    }

    fn render(
        pastes: Vec<SearchPaste>,
        page: i64,
        pages: i64,
        total: i64,
        tags: &str,
        title: &str,
    ) -> String {
        MyPastesTemplate {
            static_domain: "static.example.test".to_string(),
            s3_bucket_url: "https://bucket.example.test/".to_string(),
            user_id: Some("sha256-abc".to_string()),
            csrf_token: "tok-123".to_string(),
            found: Vec::new(),
            pastes,
            page,
            pages,
            total,
            tags: tags.to_string(),
            active_tags: crate::paste::fix_tags(&Some(tags.to_string())),
            title: title.to_string(),
        }
        .render()
        .unwrap()
    }

    fn render_signed_out(pastes: Vec<SearchPaste>) -> String {
        let total = pastes.len() as i64;
        MyPastesTemplate {
            static_domain: "static.example.test".to_string(),
            s3_bucket_url: "https://bucket.example.test/".to_string(),
            user_id: None,
            csrf_token: "tok-123".to_string(),
            found: Vec::new(),
            pastes,
            page: 1,
            pages: 1,
            total,
            tags: String::new(),
            active_tags: Vec::new(),
            title: String::new(),
        }
        .render()
        .unwrap()
    }

    fn render_found(user_id: Option<&str>, found: Vec<SearchPaste>) -> String {
        MyPastesTemplate {
            static_domain: "static.example.test".to_string(),
            s3_bucket_url: "https://bucket.example.test/".to_string(),
            user_id: user_id.map(str::to_string),
            csrf_token: "tok-123".to_string(),
            found,
            pastes: Vec::new(),
            page: 1,
            pages: 1,
            total: 0,
            tags: String::new(),
            active_tags: Vec::new(),
            title: String::new(),
        }
        .render()
        .unwrap()
    }

    const NASTY_TITLE: &str = "a&b=c #1 100% C++";
    const NASTY_TITLE_ENCODED: &str = "a%26b%3Dc%20%231%20100%25%20C%2B%2B";

    #[test]
    fn my_pastes_links_percent_encode_the_title_and_tags() {
        let html = render(
            vec![paste("abc123", Some("Hello"), &["kitty"])],
            2,
            3,
            25,
            "x&y",
            NASTY_TITLE,
        );

        // Previous, Next, and the tag badge all keep the filters intact.
        for link in [
            format!("page=1&amp;tags=x%26y&amp;title={NASTY_TITLE_ENCODED}"),
            format!("page=3&amp;tags=x%26y&amp;title={NASTY_TITLE_ENCODED}"),
            format!("tags=kitty&amp;title={NASTY_TITLE_ENCODED}"),
        ] {
            assert!(html.contains(&link), "missing link {link}");
        }

        // The raw title must never be glued into a URL.
        assert!(!html.contains("title=a&"));
        assert!(!html.contains("title=a "));
    }

    #[test]
    fn my_pastes_tags_being_searched_for_are_highlighted() {
        let html = render(
            vec![paste("abc123", Some("Hello"), &["kitty", "fox"])],
            1,
            1,
            1,
            "Kitty!",
            "",
        );

        // Same as the search page: searched tags are primary, the rest secondary.
        assert!(html.contains("<span class=\"badge bg-primary me-1\">kitty</span>"));
        assert!(html.contains("<span class=\"badge bg-secondary me-1\">fox</span>"));
    }

    #[test]
    fn my_pastes_tags_are_all_secondary_without_a_tag_search() {
        let html = render(
            vec![paste("abc123", Some("Hello"), &["kitty", "fox"])],
            1,
            1,
            1,
            "",
            "hello",
        );

        assert!(!html.contains("bg-primary me-1"));
        assert!(html.contains("<span class=\"badge bg-secondary me-1\">kitty</span>"));
    }

    #[test]
    fn my_pastes_search_boxes_are_html_escaped() {
        let html = render(vec![], 1, 1, 0, "", "\"><i>boo</i>");

        assert!(!html.contains("<i>boo</i>"));
        assert!(html.contains("value=\"&#34;&#62;&#60;i&#62;boo&#60;/i&#62;\""));
    }

    #[test]
    fn my_pastes_dates_are_labelled_utc_and_machine_readable() {
        let html = render(vec![paste("abc123", Some("Hello"), &[])], 1, 1, 1, "", "");

        assert!(html.contains(
            "<time datetime=\"2026-12-18T14:05:09Z\">2026-12-18 14:05 UTC</time>"
        ));
    }

    #[test]
    fn my_pastes_untitled_pastes_show_their_id() {
        let html = render(vec![paste("abc123", None, &[])], 1, 1, 1, "", "");

        assert!(html.contains("href=\"/pastebin/abc123\">abc123</a>"));
    }

    #[test]
    fn my_pastes_first_page_only_links_forward() {
        let html = render(vec![paste("abc123", Some("Hello"), &[])], 1, 2, 11, "", "");

        assert!(html.contains("page=2&amp;"));
        assert!(!html.contains("page=0"));
    }

    #[test]
    fn my_pastes_empty_lists_explain_themselves() {
        let none_yet = render(vec![], 1, 1, 0, "", "");
        assert!(none_yet.contains("You haven't made any pastes yet!"));

        let no_match = render(vec![], 1, 1, 0, "", "kitten");
        assert!(no_match.contains("No pastes matched your search!"));
    }

    #[test]
    fn my_pastes_signed_out_shows_the_banner_with_a_way_back() {
        let html = render_signed_out(vec![paste("abc123", Some("Hello"), &[])]);

        assert!(html.contains("role=\"status\""));
        assert!(html.contains("href=\"/pastebin/auth/discord/start?next=/pastebin/mypastes\""));
        // It's upfront about how little is remembered, and for how long.
        assert!(html.contains(&format!(
            "Only your {} most recent pastes",
            crate::session::MAX_SESSION_PASTES
        )));
        assert!(html.contains("when you close your browser"));
        // The pastes from this browser are listed.
        assert!(html.contains("href=\"/pastebin/abc123\">Hello</a>"));
    }

    #[test]
    fn my_pastes_signed_out_has_no_searching_or_paging() {
        let html = render_signed_out(vec![paste("abc123", Some("Hello"), &[])]);

        assert!(!html.contains("action=\"/pastebin/mypastes\""));
        assert!(!html.contains("id=\"titlebox\""));
        assert!(!html.contains("Paste pages"));
    }

    #[test]
    fn my_pastes_signed_out_empty_list_explains_itself() {
        let html = render_signed_out(vec![]);

        assert!(html.contains("No pastes from this browser yet!"));
        assert!(!html.contains("You haven't made any pastes yet!"));
        // The banner is still there, so there's still a way to sign in.
        assert!(html.contains("next=/pastebin/mypastes"));
    }

    #[test]
    fn my_pastes_signed_in_has_no_banner() {
        let html = render(vec![paste("abc123", Some("Hello"), &[])], 1, 1, 1, "", "");

        assert!(!html.contains("role=\"status\""));
        assert!(html.contains("id=\"titlebox\""));
    }

    #[test]
    fn nav_shows_my_pastes_to_everyone_but_sign_out_only_when_signed_in() {
        let signed_out = render_signed_out(vec![]);
        assert!(signed_out.contains("href=\"/pastebin/mypastes\">My Pastes</a>"));
        assert!(signed_out.contains("Sign In</a>"));
        assert!(!signed_out.contains("Sign Out"));

        let signed_in = render(vec![], 1, 1, 0, "", "");
        assert!(signed_in.contains("href=\"/pastebin/mypastes\">My Pastes</a>"));
        assert!(signed_in.contains("Sign Out"));
        assert!(!signed_in.contains("Sign In</a>"));
    }

    #[test]
    fn my_pastes_found_card_lists_every_paste_ticked_and_ready_to_claim() {
        let html = render_found(
            Some("sha256-abc"),
            vec![
                paste("abc123", Some("First"), &[]),
                paste("def456", Some("Second"), &[]),
            ],
        );

        assert!(html.contains("Found in this browser"));
        assert!(html.contains("action=\"/pastebin/mypastes/claim\""));
        assert!(html.contains("method=\"post\""));
        assert!(html.contains("name=\"csrf_token\" type=\"hidden\" value=\"tok-123\""));
        assert!(html.contains("Claim selected"));

        // One tick box per paste, all ticked to begin with.
        for id in ["abc123", "def456"] {
            let box_start = html.find(&format!("id=\"claim-{id}\"")).expect(id);
            let tag_start = html[..box_start].rfind("<input").unwrap();
            let tag_end = box_start + html[box_start..].find('>').unwrap();
            let tag = &html[tag_start..tag_end];
            assert!(tag.contains("checked"), "{id} should start ticked: {tag}");
            assert!(tag.contains("name=\"paste_id\""), "{tag}");
            assert!(tag.contains(&format!("value=\"{id}\"")), "{tag}");
        }
        assert_eq!(html.matches("name=\"paste_id\"").count(), 2);
        // The select-all box starts hidden: the page's JavaScript reveals it.
        assert!(html.contains("class=\"form-check-input d-none\" id=\"claim-all\""));
    }

    #[test]
    fn my_pastes_found_card_escapes_titles() {
        let html = render_found(
            Some("sha256-abc"),
            vec![paste("abc123", Some("\"><script>boo()</script>"), &[])],
        );

        assert!(!html.contains("<script>boo()</script>"));
    }

    #[test]
    fn my_pastes_found_card_is_left_out_when_there_is_nothing_to_claim() {
        let html = render_found(Some("sha256-abc"), vec![]);

        assert!(!html.contains("Found in this browser"));
        assert!(!html.contains("/pastebin/mypastes/claim"));
        assert!(!html.contains("tok-123"));
    }

    #[test]
    fn my_pastes_found_card_is_never_shown_signed_out() {
        // Signed out visitors already see these pastes in the main list; there
        // is nothing to claim them into yet.
        let html = render_found(None, vec![paste("abc123", Some("First"), &[])]);

        assert!(!html.contains("Found in this browser"));
        assert!(!html.contains("/pastebin/mypastes/claim"));
        assert!(!html.contains("tok-123"));
    }

    #[test]
    fn my_pastes_rows_have_download_edit_and_delete_buttons() {
        let html = render(
            vec![paste("abc123", Some("Hello"), &["kitty", "fox"])],
            1,
            1,
            1,
            "",
            "",
        );

        // Download goes straight to the content, like on the paste's own page.
        assert!(html.contains("href=\"https://bucket.example.test/key-abc123\""));
        assert!(html.contains("aria-label=\"Download Hello\""));
        assert!(html.contains("download>"));

        // Edit hands the title and tags to the edit box...
        assert!(html.contains("js-edit"));
        assert!(html.contains("aria-label=\"Edit Hello\""));
        assert!(html.contains("data-paste-id=\"abc123\""));
        assert!(html.contains("data-title=\"Hello\""));
        assert!(html.contains("data-tags=\"kitty fox\""));

        // ...and delete says which paste it's about.
        assert!(html.contains("js-delete"));
        assert!(html.contains("aria-label=\"Delete Hello\""));
        assert!(html.contains("data-name=\"Hello\""));

        // Both need JavaScript, so they start hidden.
        assert_eq!(html.matches("d-none js-").count(), 2);
    }

    #[test]
    fn my_pastes_edit_box_comes_with_a_csrf_token() {
        let html = render(vec![paste("abc123", Some("Hello"), &[])], 1, 1, 1, "", "");

        assert!(html.contains("id=\"edit-paste-modal\""));
        assert!(html.contains("id=\"edit-paste-form\""));
        assert!(html.contains("name=\"csrf_token\" value=\"tok-123\""));
        assert!(html.contains("id=\"edit-title\" name=\"title\" maxlength=\"50\""));
        assert!(html.contains("id=\"edit-tags\" name=\"tags\" maxlength=\"250\""));
    }

    #[test]
    fn my_pastes_untitled_pastes_are_edited_without_their_id_as_a_title() {
        let html = render(vec![paste("abc123", None, &[])], 1, 1, 1, "", "");

        // The list shows the id in place of a title, but the edit box starts empty,
        // so saving it doesn't make the id the title.
        assert!(html.contains("aria-label=\"Edit abc123\""));
        assert!(html.contains("data-title=\"\""));
        assert!(html.contains("data-name=\"abc123\""));
    }

    #[test]
    fn my_pastes_drive_hosted_pastes_have_no_download_button() {
        let mut drive = paste("abc123", Some("Hello"), &[]);
        drive.on_drive = true;
        let html = render(vec![drive], 1, 1, 1, "", "");

        assert!(!html.contains("Download Hello"));
        assert!(!html.contains("bucket.example.test"));
        // Just like on the paste's own page, the rest is still there.
        assert!(html.contains("js-edit"));
        assert!(html.contains("js-delete"));
    }

    #[test]
    fn my_pastes_button_attributes_are_html_escaped() {
        let nasty = "\"><script>boo()</script>";
        let html = render(vec![paste("abc123", Some(nasty), &[])], 1, 1, 1, "", "");

        assert!(!html.contains("<script>boo()</script>"));
        assert!(!html.contains("data-title=\"\"><script"));
        assert!(!html.contains("data-name=\"\"><script"));
    }

    #[test]
    fn my_pastes_signed_out_rows_have_the_buttons_too() {
        // Their pastes are theirs through the cookie, which is enough for the
        // edit and delete routes, so the buttons are there as on the paste's page.
        let html = render_signed_out(vec![paste("abc123", Some("Hello"), &[])]);

        assert!(html.contains("js-edit"));
        assert!(html.contains("js-delete"));
        assert!(html.contains("name=\"csrf_token\" value=\"tok-123\""));
    }

    #[test]
    fn my_pastes_empty_lists_have_no_edit_box() {
        let html = render(vec![], 1, 1, 0, "", "");

        assert!(!html.contains("edit-paste-modal"));
    }

    #[test]
    fn my_pastes_found_card_has_no_edit_or_delete_buttons() {
        let html = render_found(Some("sha256-abc"), vec![paste("abc123", Some("First"), &[])]);

        assert!(html.contains("Found in this browser"));
        assert!(!html.contains("js-edit"));
        assert!(!html.contains("js-delete"));
    }

    #[test]
    fn search_json_only_has_the_public_fields() {
        // SearchPaste is what tag search sends to the browser as JSON. Anything
        // else it carries (where the content is kept, whether it's on Drive) must
        // stay out of that, and a new field has to be added here on purpose.
        let mut drive = paste("abc123", Some("Hello"), &["kitty"]);
        drive.on_drive = true;

        let json = serde_json::to_value(&drive).unwrap();
        let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();

        assert_eq!(keys, ["date", "format", "paste_id", "tags", "title", "views"]);
    }
}
