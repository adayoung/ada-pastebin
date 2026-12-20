//! The "Your data" page: a friendly look at everything someone has pasted.
//!
//! The numbers cover every paste the account owns, encrypted ones included,
//! since they're all the person's data. (My Pastes leaves encrypted pastes out
//! of its list because a list of titles couldn't open them, but there's nothing
//! to open here, only counts and sizes.)
//!
//! Where a paste lives is told by `gdrivedl`: when it's set the content is on
//! the person's Google Drive, otherwise it's in the datastore (the S3 bucket).

use crate::errors::PastebinError;
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use sqlx::postgres::PgPool;
use sqlx::{query_as, FromRow};

/// How many months the activity chart covers, ending with the current one.
pub const CHART_MONTHS: u32 = 12;

// The chart is drawn in a 500 x 220 box, which the page scales to fill its card.
// It's tall on purpose: the card sits next to the 10 row "Most viewed" list, and
// a taller chart keeps the skyline from floating in empty space.
// Bars stand on `CHART_BASELINE` and the month letters sit underneath them.
pub const BAR_WIDTH: u32 = 30;
const BAR_GAP: u32 = 12;
const CHART_PADDING: u32 = 4;
pub const CHART_WIDTH: u32 =
    2 * CHART_PADDING + CHART_MONTHS * BAR_WIDTH + (CHART_MONTHS - 1) * BAR_GAP;
pub const CHART_BASELINE: u32 = 196;
pub const CHART_LABEL_Y: u32 = 212;
pub const CHART_HEIGHT: u32 = 220;

/// The tallest a bar gets (the busiest month). It leaves a little headroom
/// above the baseline, because the smallest slices are nudged up to be visible.
const MAX_BAR_HEIGHT: i64 = 188;

/// The shortest a slice of a bar can be, so one lonely paste still shows up.
const MIN_SLICE_HEIGHT: u32 = 4;

/// The height of the little stub that marks a month with no pastes.
const EMPTY_STUB_HEIGHT: u32 = 3;

/// The totals shown on the page.
#[derive(FromRow)]
pub struct DataStats {
    pub pastes: i64,
    /// How many of the pastes have their content on Google Drive.
    pub on_drive: i64,
    pub encrypted: i64,
    /// Bytes stored in the datastore (as stored, so after compression).
    pub store_bytes: i64,
    /// Bytes saved to Google Drive.
    pub drive_bytes: i64,
    pub views: i64,
    pub first_date: Option<DateTime<Utc>>,
}

impl DataStats {
    /// The pastes whose content is in the datastore.
    pub fn in_datastore(&self) -> i64 {
        self.pastes - self.on_drive
    }

    pub fn size(&self) -> String {
        format_bytes(self.store_bytes + self.drive_bytes)
    }

    pub fn store_size(&self) -> String {
        format_bytes(self.store_bytes)
    }

    pub fn drive_size(&self) -> String {
        format_bytes(self.drive_bytes)
    }

    /// The month and year of the first paste, like "December 2026".
    pub fn since(&self) -> Option<String> {
        self.first_date.map(|date| date.format("%B %Y").to_string())
    }
}

/// Everything the account owns, in one pass over its pastes.
pub async fn stats(db: &PgPool, user_id: &str) -> Result<DataStats, PastebinError> {
    let stats = query_as!(
        DataStats,
        r#"
        SELECT
            COUNT(*) AS "pastes!",
            COUNT(*) FILTER (WHERE gdrivedl IS NOT NULL) AS "on_drive!",
            COUNT(*) FILTER (WHERE encrypted) AS "encrypted!",
            COALESCE(SUM(s3_content_length) FILTER (WHERE gdrivedl IS NULL), 0)::bigint AS "store_bytes!",
            COALESCE(SUM(s3_content_length) FILTER (WHERE gdrivedl IS NOT NULL), 0)::bigint AS "drive_bytes!",
            COALESCE(SUM(views), 0)::bigint AS "views!",
            MIN(date) AS first_date
        FROM pastebin
        WHERE user_id = $1
        "#,
        user_id,
    )
    .fetch_one(db)
    .await?;

    Ok(stats)
}

/// How many pastes the "Most viewed" card lists.
pub const TOP_PASTES: i64 = 10;

/// One of the most viewed pastes, with just enough to link to it.
#[derive(FromRow)]
pub struct TopPaste {
    pub paste_id: String,
    pub title: Option<String>,
    pub views: i64,
}

impl TopPaste {
    /// The title, or the paste's id when it doesn't have one (like My Pastes).
    pub fn get_title(&self) -> String {
        match self.title.as_deref() {
            Some("") | None => self.paste_id.clone(),
            Some(title) => title.to_string(),
        }
    }
}

/// The account's most viewed pastes, busiest first.
///
/// Encrypted pastes are left out, like on My Pastes, because a plain link can't
/// open them. Pastes nobody has looked at yet aren't listed either, since this
/// is a list of the most viewed ones. Ties go to the newer paste, and then to
/// the paste id, so the order never shuffles between page loads.
pub async fn top_pastes(db: &PgPool, user_id: &str) -> Result<Vec<TopPaste>, PastebinError> {
    let pastes = query_as!(
        TopPaste,
        r#"
        SELECT paste_id, title, views
        FROM pastebin
        WHERE user_id = $1 AND NOT encrypted AND views > 0
        ORDER BY views DESC, date DESC, paste_id
        LIMIT $2
        "#,
        user_id,
        TOP_PASTES,
    )
    .fetch_all(db)
    .await?;

    Ok(pastes)
}

/// How many pastes were made in one calendar month (UTC), by where they went.
#[derive(FromRow)]
pub struct MonthCount {
    pub year: i32,
    pub month: i32,
    pub datastore: i64,
    pub drive: i64,
}

/// The first moment of the oldest month on the chart.
pub fn window_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let (year, month) = month_at(now, CHART_MONTHS - 1);
    Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

/// Pastes per month since `since`, which should come from `window_start`.
/// Months without any pastes aren't returned.
pub async fn monthly_counts(
    db: &PgPool,
    user_id: &str,
    since: DateTime<Utc>,
) -> Result<Vec<MonthCount>, PastebinError> {
    let counts = query_as!(
        MonthCount,
        r#"
        SELECT
            EXTRACT(YEAR FROM date AT TIME ZONE 'UTC')::int4 AS "year!",
            EXTRACT(MONTH FROM date AT TIME ZONE 'UTC')::int4 AS "month!",
            COUNT(*) FILTER (WHERE gdrivedl IS NULL) AS "datastore!",
            COUNT(*) FILTER (WHERE gdrivedl IS NOT NULL) AS "drive!"
        FROM pastebin
        WHERE user_id = $1 AND date >= $2
        GROUP BY 1, 2
        "#,
        user_id,
        since,
    )
    .fetch_all(db)
    .await?;

    Ok(counts)
}

/// One month of the chart, with everything the template needs to draw it.
///
/// The Google Drive part of a bar is drawn as the whole stack, and the datastore
/// part goes in front of it at the bottom, so the two colours meet cleanly.
pub struct ActivityBar {
    /// The month's first letter, written under the bar.
    pub label: String,
    /// What the tooltip says, like "Dec 2026: 3 pastes (2 in the datastore, 1 on Google Drive)".
    pub title: String,
    pub total: i64,
    pub x: u32,
    pub label_x: u32,
    pub stack_y: u32,
    pub stack_h: u32,
    pub store_y: u32,
    pub store_h: u32,
    pub drive_h: u32,
}

/// The (year, month) that's `back` months before the one `date` is in.
fn month_at(date: DateTime<Utc>, back: u32) -> (i32, u32) {
    let index = date.year() * 12 + date.month0() as i32 - back as i32;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

/// How tall a slice of `count` pastes is, when `max` pastes is the tallest bar.
fn slice_height(count: i64, max: i64) -> u32 {
    if count <= 0 || max <= 0 {
        return 0;
    }
    let height = (count * MAX_BAR_HEIGHT + max / 2) / max;
    (height as u32).max(MIN_SLICE_HEIGHT)
}

/// The bars for the last `CHART_MONTHS` months, oldest first.
///
/// The chart is vague on purpose: there are no numbers on it, and the busiest
/// month is always the tallest bar. Months with nothing in them get a small
/// stub so the timeline doesn't have holes.
pub fn activity_bars(counts: &[MonthCount], now: DateTime<Utc>) -> Vec<ActivityBar> {
    let months: Vec<(i32, u32, i64, i64)> = (0..CHART_MONTHS)
        .map(|i| {
            let (year, month) = month_at(now, CHART_MONTHS - 1 - i);
            let (datastore, drive) = counts
                .iter()
                .filter(|c| c.year == year && c.month == month as i32)
                .fold((0, 0), |(s, d), c| (s + c.datastore, d + c.drive));
            (year, month, datastore, drive)
        })
        .collect();

    let max = months
        .iter()
        .map(|(_, _, datastore, drive)| datastore + drive)
        .max()
        .unwrap_or(0);

    months
        .into_iter()
        .enumerate()
        .map(|(i, (year, month, datastore, drive))| {
            let total = datastore + drive;
            let store_h = slice_height(datastore, max);
            let drive_h = slice_height(drive, max);
            let stack_h = if total == 0 {
                EMPTY_STUB_HEIGHT
            } else {
                store_h + drive_h
            };
            let x = CHART_PADDING + i as u32 * (BAR_WIDTH + BAR_GAP);

            let first_of_month = NaiveDate::from_ymd_opt(year, month, 1);
            let label: String = first_of_month
                .map(|date| date.format("%b").to_string().chars().take(1).collect())
                .unwrap_or_default();
            let month_name = first_of_month
                .map(|date| date.format("%b %Y").to_string())
                .unwrap_or_default();
            let title = match total {
                0 => format!("{month_name}: no pastes"),
                1 => format!(
                    "{month_name}: 1 paste ({})",
                    where_they_went(datastore, drive)
                ),
                _ => format!(
                    "{month_name}: {total} pastes ({})",
                    where_they_went(datastore, drive)
                ),
            };

            ActivityBar {
                label,
                title,
                total,
                x,
                label_x: x + BAR_WIDTH / 2,
                stack_y: CHART_BASELINE - stack_h,
                stack_h,
                store_y: CHART_BASELINE - store_h,
                store_h,
                drive_h,
            }
        })
        .collect()
}

/// "2 in the datastore, 1 on Google Drive", leaving out whichever is zero.
fn where_they_went(datastore: i64, drive: i64) -> String {
    match (datastore, drive) {
        (datastore, 0) => format!("{datastore} in the datastore"),
        (0, drive) => format!("{drive} on Google Drive"),
        (datastore, drive) => format!("{datastore} in the datastore, {drive} on Google Drive"),
    }
}

/// A size for people, like "512 bytes", "1.3 MB" or "2 GB".
pub fn format_bytes(bytes: i64) -> String {
    let bytes = bytes.max(0);
    if bytes < 1024 {
        return if bytes == 1 {
            "1 byte".to_string()
        } else {
            format!("{bytes} bytes")
        };
    }

    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // 1023.95 is the first value that would be written as "1024.0".
    while value >= 1023.95 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    let number = format!("{value:.1}");
    let number = number.strip_suffix(".0").unwrap_or(&number);
    format!("{number} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(year: i32, month: u32, day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, 12, 30, 0).unwrap()
    }

    fn count(year: i32, month: i32, datastore: i64, drive: i64) -> MonthCount {
        MonthCount {
            year,
            month,
            datastore,
            drive,
        }
    }

    #[test]
    fn sizes_are_written_for_people() {
        for (bytes, text) in [
            (-5, "0 bytes"),
            (0, "0 bytes"),
            (1, "1 byte"),
            (512, "512 bytes"),
            (1023, "1023 bytes"),
            (1024, "1 KB"),
            (1536, "1.5 KB"),
            (1024 * 1024, "1 MB"),
            (1_400_000, "1.3 MB"),
            (3 * 1024 * 1024 * 1024, "3 GB"),
            (5 * 1024 * 1024 * 1024 * 1024, "5 TB"),
            (i64::MAX, "8388608 TB"),
        ] {
            assert_eq!(format_bytes(bytes), text, "{bytes}");
        }
    }

    #[test]
    fn sizes_never_round_up_to_1024_of_a_smaller_unit() {
        // 1048575 bytes is 1023.999 KB, which should read as 1 MB.
        assert_eq!(format_bytes(1024 * 1024 - 1), "1 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 - 1), "1 GB");
    }

    #[test]
    fn the_window_starts_eleven_months_back() {
        assert_eq!(
            window_start(at(2026, 12, 19)),
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
        );
        // Across a year boundary.
        assert_eq!(
            window_start(at(2027, 3, 31)),
            Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap()
        );
        assert_eq!(
            window_start(at(2027, 1, 1)),
            Utc.with_ymd_and_hms(2026, 2, 1, 0, 0, 0).unwrap()
        );
    }

    #[test]
    fn the_chart_always_has_twelve_months_ending_now() {
        let bars = activity_bars(&[], at(2027, 2, 14));

        assert_eq!(bars.len(), 12);
        let titles: Vec<&str> = bars.iter().map(|bar| bar.title.as_str()).collect();
        assert_eq!(titles.first(), Some(&"Mar 2026: no pastes"));
        assert_eq!(titles.last(), Some(&"Feb 2027: no pastes"));
        let letters: String = bars.iter().map(|bar| bar.label.as_str()).collect();
        assert_eq!(letters, "MAMJJASONDJF");
    }

    #[test]
    fn empty_months_get_a_small_stub_on_the_baseline() {
        let bars = activity_bars(&[], at(2026, 12, 19));

        for bar in &bars {
            assert_eq!(bar.total, 0);
            assert_eq!((bar.store_h, bar.drive_h), (0, 0));
            assert_eq!(bar.stack_h, EMPTY_STUB_HEIGHT);
            assert_eq!(bar.stack_y + bar.stack_h, CHART_BASELINE);
        }
    }

    #[test]
    fn the_busiest_month_is_the_tallest_bar() {
        let counts = [
            count(2026, 11, 10, 0),
            count(2026, 12, 5, 0),
            count(2026, 6, 1, 0),
        ];
        let bars = activity_bars(&counts, at(2026, 12, 19));

        let height_of = |title: &str| {
            bars.iter()
                .find(|bar| bar.title.starts_with(title))
                .unwrap()
                .stack_h
        };
        assert_eq!(height_of("Nov 2026"), MAX_BAR_HEIGHT as u32);
        assert_eq!(height_of("Dec 2026"), MAX_BAR_HEIGHT as u32 / 2);
        assert!(height_of("Jun 2026") >= MIN_SLICE_HEIGHT);
        assert!(height_of("Jun 2026") < height_of("Dec 2026"));
    }

    #[test]
    fn a_lonely_paste_is_still_visible_next_to_a_huge_month() {
        let counts = [count(2026, 11, 100_000, 0), count(2026, 12, 1, 0)];
        let bars = activity_bars(&counts, at(2026, 12, 19));

        assert_eq!(bars.last().unwrap().store_h, MIN_SLICE_HEIGHT);
    }

    #[test]
    fn bars_never_poke_out_of_the_top_of_the_chart() {
        // The worst case: both slices are rounded up to the minimum height.
        let counts = [count(2026, 11, 100_000, 100_000), count(2026, 12, 1, 1)];
        let bars = activity_bars(&counts, at(2026, 12, 19));

        for bar in &bars {
            assert!(bar.stack_h <= CHART_BASELINE, "{}", bar.title);
            assert_eq!(bar.stack_y + bar.stack_h, CHART_BASELINE);
        }
    }

    #[test]
    fn datastore_and_drive_slices_stack_with_the_datastore_at_the_bottom() {
        let counts = [count(2026, 12, 3, 1)];
        let bars = activity_bars(&counts, at(2026, 12, 19));
        let bar = bars.last().unwrap();

        assert_eq!(bar.total, 4);
        assert!(bar.store_h > bar.drive_h);
        assert_eq!(bar.stack_h, bar.store_h + bar.drive_h);
        assert_eq!(bar.store_y + bar.store_h, CHART_BASELINE);
        assert_eq!(bar.stack_y + bar.stack_h, CHART_BASELINE);
        assert_eq!(
            bar.title,
            "Dec 2026: 4 pastes (3 in the datastore, 1 on Google Drive)"
        );
    }

    #[test]
    fn tooltips_leave_out_a_destination_with_no_pastes() {
        let counts = [
            count(2026, 10, 2, 0),
            count(2026, 11, 0, 1),
            count(2026, 12, 0, 5),
        ];
        let bars = activity_bars(&counts, at(2026, 12, 19));
        let titles: Vec<&str> = bars.iter().map(|bar| bar.title.as_str()).collect();

        assert!(titles.contains(&"Oct 2026: 2 pastes (2 in the datastore)"));
        assert!(titles.contains(&"Nov 2026: 1 paste (1 on Google Drive)"));
        assert!(titles.contains(&"Dec 2026: 5 pastes (5 on Google Drive)"));
    }

    #[test]
    fn months_outside_the_window_are_ignored() {
        // Jan 2026 is just inside a window that ends in Dec 2026, Dec 2025 is not.
        let counts = [count(2025, 12, 9, 9), count(2026, 1, 2, 0)];
        let bars = activity_bars(&counts, at(2026, 12, 19));

        assert_eq!(bars.iter().map(|bar| bar.total).sum::<i64>(), 2);
        assert_eq!(
            bars.first().unwrap().title,
            "Jan 2026: 2 pastes (2 in the datastore)"
        );
    }

    #[test]
    fn bars_sit_side_by_side_inside_the_chart() {
        let bars = activity_bars(&[], at(2026, 12, 19));

        for pair in bars.windows(2) {
            assert_eq!(pair[1].x - pair[0].x, BAR_WIDTH + BAR_GAP);
        }
        let last = bars.last().unwrap();
        assert_eq!(last.x + BAR_WIDTH + CHART_PADDING, CHART_WIDTH);
        assert_eq!(bars[0].label_x, bars[0].x + BAR_WIDTH / 2);
    }

    #[test]
    fn stats_helpers_describe_the_totals() {
        let stats = DataStats {
            pastes: 10,
            on_drive: 4,
            encrypted: 2,
            store_bytes: 2048,
            drive_bytes: 1024,
            views: 99,
            first_date: Some(at(2026, 3, 9)),
        };

        assert_eq!(stats.in_datastore(), 6);
        assert_eq!(stats.size(), "3 KB");
        assert_eq!(stats.store_size(), "2 KB");
        assert_eq!(stats.drive_size(), "1 KB");
        assert_eq!(stats.since().as_deref(), Some("March 2026"));
    }

    #[test]
    fn top_pastes_fall_back_to_their_id_when_untitled() {
        let paste = |title: Option<&str>| TopPaste {
            paste_id: "abc123".to_string(),
            title: title.map(str::to_string),
            views: 7,
        };

        assert_eq!(paste(Some("My notes")).get_title(), "My notes");
        assert_eq!(paste(Some("")).get_title(), "abc123");
        assert_eq!(paste(None).get_title(), "abc123");
    }

    #[test]
    fn no_first_date_means_no_since() {
        let stats = DataStats {
            pastes: 0,
            on_drive: 0,
            encrypted: 0,
            store_bytes: 0,
            drive_bytes: 0,
            views: 0,
            first_date: None,
        };

        assert_eq!(stats.since(), None);
        assert_eq!(stats.size(), "0 bytes");
    }
}
