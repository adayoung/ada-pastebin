use crate::paste::{Paste, SearchPaste};
use crate::yourdata::{ActivityBar, DataStats, TopPaste};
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
#[template(path = "yourdata.html.j2")]
pub struct YourDataTemplate {
    pub static_domain: String,
    pub user_id: Option<String>,
    pub stats: DataStats,
    /// One bar for each of the last few months, oldest first.
    pub bars: Vec<ActivityBar>,
    /// How many pastes the bars add up to.
    pub recent: i64,
    /// The most viewed pastes, busiest first.
    pub top_pastes: Vec<TopPaste>,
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

    #[test]
    fn my_pastes_signed_in_links_to_your_data_and_signed_out_does_not() {
        let signed_in = render(vec![], 1, 1, 0, "", "");
        assert!(signed_in.contains("href=\"/pastebin/yourdata\""));
        assert!(signed_in.contains("Your data"));

        let signed_out = render_signed_out(vec![]);
        assert!(!signed_out.contains("/pastebin/yourdata"));
    }

    fn data_stats(pastes: i64, on_drive: i64, encrypted: i64) -> DataStats {
        DataStats {
            pastes,
            on_drive,
            encrypted,
            store_bytes: 2048,
            drive_bytes: 1024 * 1024,
            views: 123,
            first_date: Some(Utc.with_ymd_and_hms(2026, 3, 9, 8, 0, 0).unwrap()),
        }
    }

    fn render_your_data(stats: DataStats, bars: Vec<ActivityBar>) -> String {
        render_your_data_with_top(stats, bars, Vec::new())
    }

    fn render_your_data_with_top(
        stats: DataStats,
        bars: Vec<ActivityBar>,
        top_pastes: Vec<TopPaste>,
    ) -> String {
        let recent = bars.iter().map(|bar| bar.total).sum();
        YourDataTemplate {
            static_domain: "static.example.test".to_string(),
            user_id: Some("sha256-abc".to_string()),
            stats,
            bars,
            recent,
            top_pastes,
        }
        .render()
        .unwrap()
    }

    fn top_paste(paste_id: &str, title: Option<&str>, views: i64) -> TopPaste {
        TopPaste {
            paste_id: paste_id.to_string(),
            title: title.map(str::to_string),
            views,
        }
    }

    fn december_bars(datastore: i64, drive: i64) -> Vec<ActivityBar> {
        let counts = [crate::yourdata::MonthCount {
            year: 2026,
            month: 12,
            datastore,
            drive,
        }];
        crate::yourdata::activity_bars(
            &counts,
            Utc.with_ymd_and_hms(2026, 12, 19, 14, 0, 0).unwrap(),
        )
    }

    #[test]
    fn your_data_shows_the_totals() {
        let html = render_your_data(data_stats(10, 4, 0), december_bars(6, 4));

        assert!(html.contains("Your data"));
        assert!(html.contains("<div class=\"fs-3 fw-bold\">10</div>"));
        assert!(html.contains("pastes shared"));
        assert!(html.contains("6 in the datastore<br>4 on Google Drive"));
        assert!(html.contains("<div class=\"fs-3 fw-bold\">1 MB</div>"));
        assert!(html.contains("2 KB in the datastore<br>1 MB on Google Drive"));
        assert!(html.contains("<div class=\"fs-3 fw-bold\">123</div>"));
        assert!(html.contains("views collected"));
        assert!(html.contains("<div class=\"fs-3 fw-bold\">March 2026</div>"));
        assert!(html.contains("since March 2026!"));
    }

    #[test]
    fn your_data_uses_singular_words_for_one_of_things() {
        let mut stats = data_stats(1, 0, 0);
        stats.views = 1;
        let html = render_your_data(stats, december_bars(1, 0));

        assert!(html.contains("paste shared"));
        assert!(!html.contains("pastes shared"));
        assert!(html.contains("view collected"));
        assert!(!html.contains("views collected"));
    }

    #[test]
    fn your_data_mentions_encrypted_pastes_only_when_there_are_some() {
        let with = render_your_data(data_stats(10, 0, 3), december_bars(10, 0));
        assert!(with.contains("3 encrypted"));

        let without = render_your_data(data_stats(10, 0, 0), december_bars(10, 0));
        assert!(!without.contains("encrypted"));
    }

    #[test]
    fn your_data_chart_has_a_bar_for_every_month_in_two_colours() {
        let html = render_your_data(data_stats(10, 4, 0), december_bars(6, 4));

        assert!(html.contains("<svg class=\"activity-chart\" viewBox=\"0 0 500 124\""));
        assert_eq!(html.matches("<g>").count(), 12);
        assert!(html.contains(
            "<title>Dec 2026: 10 pastes (6 in the datastore, 4 on Google Drive)</title>"
        ));
        assert_eq!(html.matches("class=\"bar-store\"").count(), 1);
        assert_eq!(html.matches("class=\"bar-drive\"").count(), 1);
        assert_eq!(html.matches("class=\"bar-empty\"").count(), 11);
        assert!(html.contains("class=\"legend-dot legend-store\""));
        assert!(html.contains("class=\"legend-dot legend-drive\""));
        assert!(!html.contains("A quiet year"));
    }

    #[test]
    fn your_data_chart_leaves_out_a_colour_nobody_used() {
        let html = render_your_data(data_stats(5, 0, 0), december_bars(5, 0));

        assert_eq!(html.matches("class=\"bar-store\"").count(), 1);
        assert_eq!(html.matches("class=\"bar-drive\"").count(), 0);
    }

    #[test]
    fn your_data_says_so_when_the_last_year_was_quiet() {
        // Pastes from long ago still count in the totals, but the chart is empty.
        let html = render_your_data(data_stats(5, 0, 0), december_bars(0, 0));

        assert!(html.contains("A quiet year so far"));
        assert_eq!(html.matches("class=\"bar-empty\"").count(), 12);
        assert!(!html.contains("class=\"bar-store\""));
    }

    #[test]
    fn your_data_without_pastes_is_a_friendly_empty_state() {
        let mut stats = data_stats(0, 0, 0);
        stats.first_date = None;
        let html = render_your_data(stats, december_bars(0, 0));

        assert!(html.contains("Nothing here yet!"));
        assert!(html.contains("href=\"/pastebin/\""));
        assert!(!html.contains("<svg"));
        assert!(!html.contains("shared</div>"));
    }

    #[test]
    fn your_data_is_kept_out_of_search_engines_and_links_back() {
        let html = render_your_data(data_stats(1, 0, 0), december_bars(1, 0));

        assert!(html.contains("<meta name=\"robots\" content=\"noindex\" />"));
        assert!(html.contains("href=\"/pastebin/mypastes\""));
        assert!(html.contains("Sign Out"));
    }

    #[test]
    fn your_data_says_the_drive_access_is_let_go() {
        let html = render_your_data(data_stats(1, 1, 0), december_bars(0, 1));

        assert!(html.contains("not access to your Drive"));
    }

    #[test]
    fn your_data_lists_the_most_viewed_pastes_busiest_first() {
        let top = vec![
            top_paste("aaa111", Some("Gold"), 500),
            top_paste("bbb222", Some("Silver"), 40),
            top_paste("ccc333", Some("Bronze"), 3),
            top_paste("ddd444", Some("Fourth"), 2),
        ];
        let html = render_your_data_with_top(data_stats(10, 0, 0), december_bars(10, 0), top);

        assert!(html.contains("Most viewed"));
        assert!(html.contains("Your top 10 pastes, by views."));
        assert!(html.contains("href=\"/pastebin/aaa111\""));
        assert!(html.contains(">Gold</a>"));
        assert!(html.contains("500 views"));
        assert!(html.contains("🥇"));
        assert!(html.contains("🥈"));
        assert!(html.contains("🥉"));
        assert!(!html.contains("No views yet"));

        let position = |text: &str| html.find(text).unwrap();
        assert!(position(">Gold</a>") < position(">Silver</a>"));
        assert!(position(">Silver</a>") < position(">Bronze</a>"));
        assert!(position(">Bronze</a>") < position(">Fourth</a>"));
    }

    #[test]
    fn your_data_numbers_the_pastes_after_the_podium() {
        let top = (1..=5)
            .map(|n| top_paste(&format!("id{n}"), Some(&format!("Paste {n}")), 100 - n))
            .collect();
        let html = render_your_data_with_top(data_stats(5, 0, 0), december_bars(5, 0), top);

        assert_eq!(html.matches("🥇").count(), 1);
        assert!(html.contains("<span class=\"small text-light opacity-75\">4</span>"));
        assert!(html.contains("<span class=\"small text-light opacity-75\">5</span>"));
    }

    #[test]
    fn your_data_most_viewed_uses_singular_views_and_the_id_for_untitled_pastes() {
        let top = vec![top_paste("xyz789", None, 1)];
        let html = render_your_data_with_top(data_stats(1, 0, 0), december_bars(1, 0), top);

        assert!(html.contains("1 view<"));
        assert!(!html.contains("1 views"));
        assert!(html.contains(">xyz789</a>"));
    }

    #[test]
    fn your_data_most_viewed_escapes_titles() {
        let top = vec![top_paste("evil1", Some("<script>alert(1)</script>"), 9)];
        let html = render_your_data_with_top(data_stats(1, 0, 0), december_bars(1, 0), top);

        assert!(!html.contains("<script>alert(1)"));
        // askama writes < and > as numeric entities.
        assert!(html.contains("&#60;script&#62;alert(1)&#60;/script&#62;"));
    }

    #[test]
    fn your_data_most_viewed_has_a_friendly_empty_state() {
        let html = render_your_data(data_stats(3, 0, 0), december_bars(3, 0));

        assert!(html.contains("Most viewed"));
        assert!(html.contains("No views yet!"));
        assert!(!html.contains("<ol class=\"list-unstyled top-pastes"));
    }

    #[test]
    fn your_data_most_viewed_says_encrypted_pastes_are_not_listed() {
        let with = render_your_data(data_stats(10, 0, 3), december_bars(10, 0));
        assert!(with.contains("Encrypted pastes keep their privacy"));

        let without = render_your_data(data_stats(10, 0, 0), december_bars(10, 0));
        assert!(!without.contains("Encrypted pastes keep their privacy"));
    }

    #[test]
    fn your_data_puts_the_skyline_and_most_viewed_side_by_side() {
        let html = render_your_data(data_stats(3, 0, 0), december_bars(3, 0));

        let skyline = html.find("Your pasting skyline").unwrap();
        let most_viewed = html.find("Most viewed").unwrap();
        assert!(skyline < most_viewed);
        assert!(html.contains("col-12 col-lg-7"));
        assert!(html.contains("col-12 col-lg-5"));
    }
}
