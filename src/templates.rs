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
    pub user_id: Option<String>,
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
            user_id: Some("sha256-abc".to_string()),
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
}
