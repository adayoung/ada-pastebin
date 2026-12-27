use crate::cloudflare;
use crate::errors::PastebinError;
use crate::forms;
use crate::forms::ValidDestination;
use crate::gdrive;
use crate::runtime;
use crate::s3;
use crate::session;
use crate::utils;
use bigdecimal::BigDecimal;
use chrono::Utc;
use num_traits::FromPrimitive;
use num_traits::ToPrimitive;
use rand::RngExt;
use scc::HashMap;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use sqlx::types::chrono::DateTime;
use sqlx::Error::RowNotFound;
use sqlx::{query, query_as, query_scalar, FromRow};
use std::sync::OnceLock;
use tokio::time::{sleep, Duration};
use tracing::error;

/// Views this instance has seen since it last flushed to Postgres, keyed by paste_id.
///
/// These are deltas rather than totals. Each instance only reports what it counted
/// itself and Postgres does the adding up, so any number of instances can run side by side.
static COUNTER: OnceLock<HashMap<String, i64>> = OnceLock::new();
fn counter() -> &'static HashMap<String, i64> {
    COUNTER.get_or_init(HashMap::new)
}

/// This function can generate approximately 318 quadrillion unique paste IDs!
fn generate_paste_id() -> String {
    let url_safe_characters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.~";
    let alphanumeric = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let mut paste_id = String::new();
    let mut index: usize;

    // Ensure we don't end up with a weird character in the beginning
    index = rng.random_range(0..alphanumeric.len());
    paste_id.push(alphanumeric.chars().nth(index).unwrap());

    for _ in 0..6 {
        index = rng.random_range(0..url_safe_characters.len());
        paste_id.push(url_safe_characters.chars().nth(index).unwrap());
    }

    // Ensure we don't end up with a weird character in the end
    index = rng.random_range(0..alphanumeric.len());
    paste_id.push(alphanumeric.chars().nth(index).unwrap());

    paste_id
}

/// The most tags a paste can have (see clean_title_tags).
const MAX_TAGS: usize = 15;

/// Pastes per page on the "my pastes" page. The query pages with it and the
/// handler counts pages with it, so they can't drift apart.
pub const MY_PASTES_PER_PAGE: i64 = 10;

pub fn fix_tags(tags: &Option<String>) -> Vec<String> {
    // Tags are no more than 15 alphanumeric characters each
    let tags: Vec<String> = tags
        .clone()
        .unwrap_or_default()
        .split_whitespace()
        .map(|tag| {
            tag.chars()
                .filter(|x| char::is_alphanumeric(*x))
                .take(15)
                .collect::<String>()
                .to_lowercase()
        })
        .filter(|tag: &String| !tag.is_empty())
        .collect();
    tags
}

pub async fn new_paste(
    state: &runtime::AppState,
    form: &forms::PasteForm,
    score: f64,
    user_id: Option<String>,
    session_id: Option<String>,
    gdrive_token: &str,
) -> Result<String, PastebinError> {
    #[cfg(not(debug_assertions))]
    {
        if score < 0.5 {
            return Err(PastebinError::Forbidden(
                "Oop, bot check failed! This site is for humans!".to_string(),
            ));
        }
    }

    let mut paste = Paste::new(form, score, user_id, session_id)?;
    paste.save(state, &form.content, &form.destination, gdrive_token).await
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(from = "String")]
#[serde(untagged)]
pub enum PasteFormat {
    Ansi(String),
    Html(String),
    Text(String),
}

impl From<String> for PasteFormat {
    fn from(format: String) -> Self {
        match format.as_str() {
            "log" => PasteFormat::Ansi(format),
            "html" => PasteFormat::Html(format),
            _ => PasteFormat::Text(format),
        }
    }
}

#[derive(FromRow)]
pub struct Paste {
    pub paste_id: String,
    pub user_id: Option<String>,
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub format: PasteFormat,
    pub date: DateTime<Utc>,
    pub gdriveid: Option<String>, // Google Drive object ID
    pub gdrivedl: Option<String>, // Google Drive download URL
    pub s3_key: String,
    pub rcscore: BigDecimal, // Recaptcha score
    pub views: i64,
    pub last_seen: DateTime<Utc>,
    pub encrypted: bool,
}

// Used for DELETE /pastes/:paste_id
struct DeletePaste {
    pub s3_key: String,
    pub gdrivedl: Option<String>,
}

#[derive(FromRow, Serialize)]
pub struct SearchPaste {
    pub paste_id: String,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub format: PasteFormat,
    pub date: DateTime<Utc>,
    pub views: i64,
    // For the download button on My Pastes. These stay out of the JSON that
    // search sends. Only whether the content is on Google Drive is fetched, never
    // the Drive link itself, which can give away whose Drive it is.
    #[serde(skip)]
    pub s3_key: String,
    #[serde(skip)]
    pub on_drive: bool,
}

impl SearchPaste {
    /// The date as "YYYY-MM-DD HH:MM", for templates that can't format a
    /// DateTime themselves.
    pub fn get_date(&self) -> String {
        self.date.format("%Y-%m-%d %H:%M").to_string()
    }

    /// The date as RFC 3339 in UTC ("2026-12-18T14:05:09Z"), for the
    /// `datetime` attribute of a `<time>` element.
    pub fn get_date_iso(&self) -> String {
        self.date
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    pub fn get_title(&self) -> String {
        match self.title.as_deref() {
            Some("") | None => self.paste_id.clone(),
            Some(title) => title.to_string(),
        }
    }

    pub fn get_tags(&self) -> Vec<String> {
        self.tags.clone().unwrap_or_default()
    }

    /// The title as it was typed, for the edit box. Unlike `get_title` this
    /// doesn't fall back to the paste id, so saving an untitled paste doesn't
    /// quietly turn its id into its title.
    pub fn get_edit_title(&self) -> String {
        self.title.clone().unwrap_or_default()
    }

    /// The tags as the edit box wants them: separated by spaces.
    pub fn get_tags_text(&self) -> String {
        self.get_tags().join(" ")
    }

    /// Where to download the content from, same as the download button on the
    /// paste's own page. Pastes kept on Google Drive have no such button there,
    /// so None.
    pub fn get_download_url(&self, s3_bucket_url: &str) -> Option<String> {
        (!self.on_drive).then(|| format!("{}{}", s3_bucket_url, self.s3_key))
    }
}

impl Paste {
    fn clean_title_tags(title: &Option<String>, tags: &Option<String>) -> (String, Vec<String>) {
        // Limit title to 50 characters only
        let mut title = title.clone().unwrap_or_default();
        title = title.trim().to_string();

        // Remove leading/trailing whitespace
        title = title.chars().filter(|c| !c.is_control()).take(50).collect();

        // We want unique tags with their order preserved so no HashSet
        let tags = fix_tags(tags);
        let mut unique_tags: Vec<String> = vec![];
        for tag in tags.iter() {
            // Check before adding, so we stop at exactly MAX_TAGS
            if unique_tags.len() >= MAX_TAGS {
                break;
            }

            if !unique_tags.contains(tag) {
                unique_tags.push(tag.clone());
            }
        }
        (title, unique_tags)
    }

    fn new(
        form: &forms::PasteForm,
        score: f64,
        user_id: Option<String>,
        session_id: Option<String>,
    ) -> Result<Self, PastebinError> {
        if form.content.is_empty() {
            return Err(PastebinError::Validation("Content is empty!".to_string()));
        }

        let (title, unique_tags) = Paste::clean_title_tags(&form.title, &form.tags);

        let format = form.format.clone();
        let rcscore = match BigDecimal::from_f64(score) {
            Some(score) => score,
            None => return Err(PastebinError::Validation("Invalid score".to_string())),
        };

        let now = Utc::now();
        let paste_id = generate_paste_id(); // FIXME: Check for duplicates before using
        let paste = Paste {
            paste_id: paste_id.clone(),
            user_id,
            session_id,
            title: Some(title),
            tags: Some(unique_tags),
            format,
            date: now,
            gdriveid: None,
            gdrivedl: None,
            s3_key: "".to_string(),
            rcscore,
            views: 0,
            last_seen: now,
            encrypted: form.encrypted,
        };

        Ok(paste)
    }

    async fn save(
        &mut self,
        state: &runtime::AppState,
        content: &str,
        destination: &ValidDestination,
        gdrive_token: &str,
    ) -> Result<String, PastebinError> {
        // Convert rust types to SQLx types
        let tags: Option<&[String]> = self.tags.as_deref();

        let format = match self.format {
            PasteFormat::Ansi(ref ansi) => ansi,
            PasteFormat::Html(ref html) => html,
            PasteFormat::Text(ref text) => text,
        };

        // Determine file extension for S3
        let ext = match self.format {
            PasteFormat::Ansi(_) => "log",
            PasteFormat::Text(_) => "txt",
            PasteFormat::Html(_) => "html",
        };

        // Determine content type for S3
        let content_type = match self.format {
            PasteFormat::Ansi(_) => "text/plain".to_string(),
            PasteFormat::Text(_) => "text/plain".to_string(),
            PasteFormat::Html(_) => "text/html".to_string(),
        };

        // Crunch crunch!
        let mut s3_content: Vec<u8> = Vec::new();
        let content_encoding = utils::compress(content, &mut s3_content, destination).await?;

        // Let's append .br to the S3 key if we're using brotli compression
        let mut s3_key = format!("{}{}.{}", state.config.s3_prefix, self.paste_id, ext);
        if content_encoding == "br" {
            s3_key.push_str(".br");
        }

        let content_length = s3_content.len() as i32;
        if content_length > 2 * 1024 * 1024 && destination != &ValidDestination::GDrive {
            return Err(PastebinError::TooBig(format!("Content length is too large: {}", content_length)));
        }

        if destination == &ValidDestination::GDrive {
            let (gdriveid, gdrivedl) = gdrive::upload(
                gdrive_token,
                &s3_content,
                &content_type,
                &self.title,
                &self.tags,
                &format!("{}.{}", self.paste_id, ext),
            )
            .await?;

            self.gdriveid = Some(gdriveid);
            self.gdrivedl = Some(gdrivedl);
        }

        // Start a DB transaction
        let mut transaction = match state.db.begin().await {
            Ok(transaction) => transaction,
            Err(err) => return Err(PastebinError::Database(err)),
        };

        query!(
            r#"
            INSERT INTO pastebin (
                paste_id, user_id, session_id, title, tags, format, date,
                gdriveid, gdrivedl, s3_key, s3_content_length, rcscore,
                views, last_seen, encrypted
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13, $14, $15
            )
            "#,
            self.paste_id,
            self.user_id,
            self.session_id,
            self.title,
            tags,
            format,
            self.date,
            self.gdriveid,
            self.gdrivedl,
            s3_key,
            content_length,
            self.rcscore,
            0,
            self.last_seen,
            self.encrypted,
        )
        .execute(&mut *transaction)
        .await
        .map_err(PastebinError::Database)?;

        match s3::upload(
            state,
            &s3_key,
            s3_content,
            &content_type,
            &content_encoding,
            &self.title,
            &self.tags,
            &format!("{}.{}", self.paste_id, ext),
            destination == &ValidDestination::GDrive,
        )
        .await
        {
            Ok(_) => match transaction.commit().await {
                Ok(_) => Ok(self.paste_id.clone()),
                Err(err) => {
                    Err(PastebinError::Database(err))
                }
            },
            Err(err) => match transaction.rollback().await {
                Ok(_) => Err(PastebinError::Storage(format!("Failed to upload to S3: {}", err))),
                Err(err) => {
                    Err(PastebinError::Database(err))
                }
            },
        }
    }

    pub async fn get(db: &PgPool, paste_id: &str) -> Result<Paste, PastebinError> {
        let paste_id = paste_id.chars().take(8).collect::<String>();
        let paste = match query_as!(
            Paste,
            r#"
                SELECT paste_id, user_id, session_id, title, tags, format,
                date, gdriveid, gdrivedl, s3_key, rcscore, views, last_seen,
                encrypted
                FROM pastebin
                WHERE paste_id = $1
                "#,
            paste_id
        )
        .fetch_one(db)
        .await
        {
            Ok(paste) => paste,
            Err(err) => match err {
                RowNotFound => {
                    return Err(PastebinError::NotFound("Paste not found".to_string()));
                }
                _ => {
                    return Err(PastebinError::Database(err));
                }
            },
        };

        Ok(paste)
    }

    pub async fn edit(
        &self,
        state: &runtime::AppState,
        title: &Option<String>,
        tags: &Option<String>,
    ) -> Result<(), PastebinError> {
        let (title, unique_tags) = Paste::clean_title_tags(title, tags);

        // Convert rust types to SQLx types
        let tags: Option<&[String]> = Some(unique_tags.as_slice());

        query!(
            r#"
            UPDATE pastebin
            SET title = $1, tags = $2
            WHERE paste_id = $3
            "#,
            Some(title),
            tags,
            self.paste_id
        )
        .execute(&state.db)
        .await?;

        Ok(())
    }

    pub async fn delete(&self, state: &runtime::AppState) -> Result<(), PastebinError> {
        Paste::delete_by_id(state, &self.paste_id).await
    }

    pub async fn delete_by_id(
        state: &runtime::AppState,
        paste_id: &str,
    ) -> Result<(), PastebinError> {
        let mut transaction = state.db.begin().await?;

        let paste = query_as!(
            DeletePaste,
            r#"
            WITH paste AS (
                DELETE FROM pastebin
                WHERE paste_id = $1
                RETURNING s3_key, gdrivedl
            )
            SELECT s3_key, gdrivedl FROM paste
            "#,
            paste_id
        )
        .fetch_one(&mut *transaction)
        .await?;

        let fake_s3_delete = paste.gdrivedl.is_some();
        match s3::delete(state, &paste.s3_key, fake_s3_delete).await {
            Ok(()) => match transaction.commit().await {
                Ok(_) => {
                    let _ = cloudflare::queue().insert_async(paste.s3_key).await;
                    cloudflare::purge_cache(state, false).await;
                    Ok(())
                }
                Err(err) => {
                    Err(PastebinError::Database(err))
                }
            },
            Err(err) => match transaction.rollback().await {
                Ok(_) => Err(PastebinError::ExternalService(
                    format!("Failed to delete from S3: {}", err),
                )),
                Err(err) => {
                    Err(PastebinError::Database(err))
                }
            },
        }
    }

    pub async fn search(
        db: &PgPool,
        tags: &Vec<String>,
        page: i64,
    ) -> Result<Vec<SearchPaste>, PastebinError> {
        let pastes = query_as!(
            SearchPaste,
            r#"
            SELECT paste_id, title, tags, format, date, views, s3_key, gdrivedl IS NOT NULL AS "on_drive!"
            FROM pastebin
            WHERE
                tags @> $1::varchar[]
            ORDER BY date DESC
            LIMIT 10
            OFFSET $2
            "#,
            tags,
            (page - 1) * 10
        )
        .fetch_all(db)
        .await?;

        Ok(pastes)
    }

    /// The user's own pastes, newest first, for the "my pastes" page.
    ///
    /// Encrypted pastes are left out: their key lives in the link they were
    /// shared with, so a list of titles couldn't open them anyway.
    ///
    /// `tags` are matched the same way as in search (the paste must have all of
    /// them) and `title` is a case-insensitive substring; empty filters match
    /// everything (including old pastes with NULL tags). The title is compared
    /// with strpos() rather than LIKE, so `%`, `_` and `\` in it are plain
    /// characters and not wildcards. There are MY_PASTES_PER_PAGE pastes per
    /// page, and the row count is returned alongside so the template can render
    /// prev/next links.
    pub async fn list_for_user(
        db: &PgPool,
        user_id: &str,
        tags: &Vec<String>,
        title: &str,
        page: i64,
    ) -> Result<(Vec<SearchPaste>, i64), PastebinError> {
        let offset = (page - 1) * MY_PASTES_PER_PAGE;

        let pastes = query_as!(
            SearchPaste,
            r#"
            SELECT paste_id, title, tags, format, date, views, s3_key, gdrivedl IS NOT NULL AS "on_drive!"
            FROM pastebin
            WHERE
                user_id = $1
                AND NOT encrypted
                AND (cardinality($2::varchar[]) = 0 OR tags @> $2::varchar[])
                AND ($3::varchar IS NULL OR strpos(LOWER(title), LOWER($3)) > 0)
            ORDER BY date DESC
            LIMIT $4
            OFFSET $5
            "#,
            user_id,
            tags,
            (!title.is_empty()).then(|| title.to_string()),
            MY_PASTES_PER_PAGE,
            offset,
        )
        .fetch_all(db)
        .await?;

        let count = query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
            FROM pastebin
            WHERE
                user_id = $1
                AND NOT encrypted
                AND (cardinality($2::varchar[]) = 0 OR tags @> $2::varchar[])
                AND ($3::varchar IS NULL OR strpos(LOWER(title), LOWER($3)) > 0)
            "#,
            user_id,
            tags,
            (!title.is_empty()).then(|| title.to_string()),
        )
        .fetch_one(db)
        .await?;

        Ok((pastes, count))
    }

    /// The anonymous pastes among `paste_ids`, newest first, for the My Pastes
    /// page of someone who isn't signed in.
    ///
    /// `paste_ids` comes from the `_pb_session` cookie. Only pastes nobody
    /// owns are returned: once a paste belongs to an account (or if a cookie
    /// names one that does) it isn't listed to whoever happens to be holding
    /// the cookie. Encrypted pastes are left out here too, as on the signed in
    /// list. There's no paging, since the cookie only remembers
    /// MAX_SESSION_PASTES pastes and the query is capped to match.
    pub async fn list_for_session(
        db: &PgPool,
        paste_ids: &[String],
    ) -> Result<Vec<SearchPaste>, PastebinError> {
        let pastes = query_as!(
            SearchPaste,
            r#"
            SELECT paste_id, title, tags, format, date, views, s3_key, gdrivedl IS NOT NULL AS "on_drive!"
            FROM pastebin
            WHERE
                paste_id = ANY($1::varchar[])
                AND user_id IS NULL
                AND NOT encrypted
            ORDER BY date DESC
            LIMIT $2
            "#,
            paste_ids,
            session::MAX_SESSION_PASTES as i64,
        )
        .fetch_all(db)
        .await?;

        Ok(pastes)
    }

    /// Makes `user_id` the owner of the anonymous pastes among `paste_ids`, and
    /// returns how many changed hands.
    ///
    /// Only pastes nobody owns can be claimed, and that check is in the query on
    /// purpose. Signing out only forgets the login and leaves the `_pb_session`
    /// cookie alone, so someone else can sign in on the same browser later. A
    /// paste that's already owned by an account must never be taken over.
    pub async fn claim(
        db: &PgPool,
        user_id: &str,
        paste_ids: &[String],
    ) -> Result<u64, PastebinError> {
        let result = query!(
            r#"
            UPDATE pastebin
            SET user_id = $1
            WHERE paste_id = ANY($2::varchar[]) AND user_id IS NULL
            "#,
            user_id,
            paste_ids,
        )
        .execute(db)
        .await?;

        Ok(result.rows_affected())
    }

    pub fn get_content_url(&self, s3_bucket_url: &str) -> String {
        if self.gdrivedl.is_none() {
            format!("{}{}", s3_bucket_url, self.s3_key)
        } else {
            format!("/pastebinc/{}/content", self.paste_id)
        }
    }

    pub fn get_title(&self) -> String {
        match self.title.as_deref() {
            Some("") | None => self.paste_id.clone(),
            Some(title) => title.to_string(),
        }
    }

    pub fn get_format(&self) -> String {
        match self.format {
            PasteFormat::Ansi(_) => "log".to_string(),
            PasteFormat::Text(_) => "plain".to_string(),
            PasteFormat::Html(_) => "html".to_string(),
        }
    }

    pub fn get_tags(&self) -> Vec<String> {
        self.tags.clone().unwrap_or_default()
    }

    pub fn get_rcscore(&self) -> f64 {
        self.rcscore.to_f64().unwrap_or(0.0)
    }

    pub async fn get_views(&self) -> i64 {
        // self.views is what Postgres had when this request loaded the paste, and the
        // counter holds this instance's views since its last flush (including this one).
        // Other instances' unflushed views show up after their next flush.
        let pending = *counter()
            .entry_async(self.paste_id.clone()).await
            .and_modify(|c| *c += 1)
            .or_insert(1);
        self.views + pending
    }
}

/// Adds `views` to a paste's stored total. A paste that has been deleted matches zero rows.
async fn save_views(db: &PgPool, paste_id: &str, views: i64) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    query!(
        r#"
        UPDATE pastebin
        SET views = views + $1, last_seen = $2
        WHERE paste_id = $3
        "#,
        views,
        now,
        paste_id
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn update_views(state: &runtime::AppState, do_sleep: bool) {
    loop {
        if do_sleep {
            sleep(Duration::from_secs(state.config.update_views_interval)).await;
        }

        let mut paste_ids: Vec<String> = Vec::new();
        counter().iter_async(|key, _| {
            paste_ids.push(key.clone());
            true
        }).await;

        for paste_id in paste_ids {
            // Take the count out of the map *before* writing it. Views that arrive while
            // the write is in flight start a fresh entry instead of being wiped by a clear().
            let Some((_, views)) = counter().remove_async(&paste_id).await else {
                continue;
            };

            if let Err(err) = save_views(&state.db, &paste_id, views).await {
                error!("Failed to save {} view(s) for {}: {}", views, paste_id, err);
                // Put them back so they get another go on the next round.
                counter()
                    .entry_async(paste_id)
                    .await
                    .and_modify(|c| *c += views)
                    .or_insert(views);
            }
        }

        if !do_sleep {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(input: &str) -> Vec<String> {
        Paste::clean_title_tags(&None, &Some(input.to_string())).1
    }

    #[test]
    fn keeps_at_most_max_tags() {
        let many = (1..=20).map(|n| format!("tag{n}")).collect::<Vec<_>>().join(" ");
        let cleaned = tags(&many);

        assert_eq!(cleaned.len(), MAX_TAGS);
        // The first ones win, in order
        assert_eq!(cleaned.first().unwrap(), "tag1");
        assert_eq!(cleaned.last().unwrap(), "tag15");
    }

    #[test]
    fn exactly_max_tags_are_all_kept() {
        let exact = (1..=MAX_TAGS).map(|n| format!("tag{n}")).collect::<Vec<_>>().join(" ");
        assert_eq!(tags(&exact).len(), MAX_TAGS);
    }

    #[test]
    fn duplicates_dont_use_up_the_limit() {
        // 30 tags but only 3 are unique
        let dupes = "meow woof moo ".repeat(10);
        assert_eq!(tags(&dupes), vec!["meow", "woof", "moo"]);
    }

    #[test]
    fn tags_are_lowercased_and_stripped() {
        assert_eq!(tags("Fox! #Kitty  bun-ny"), vec!["fox", "kitty", "bunny"]);
    }
}
