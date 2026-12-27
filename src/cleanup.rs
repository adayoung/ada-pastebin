//! Hourly housekeeping: removes encrypted pastes nobody has viewed for 90 days,
//! then makes room in the bucket if it's over `cleanup_max_bytes`.

use crate::paste::Paste;
use crate::runtime;
use sqlx::{query_as, query_scalar, PgConnection};
use tokio::time::{interval, Duration};
use tracing::{error, info, warn};

struct Candidate {
    paste_id: String,
    s3_content_length: i32,
}

const RUN_EVERY: Duration = Duration::from_secs(3600);
const BATCH_SIZE: i64 = 100;
/// Any fixed number will do, as long as nothing else locks on it.
const LOCK_KEY: i64 = 0x5351_5549_5252_454c; // "SQUIRREL"

pub async fn run(state: &runtime::AppState) {
    let mut timer = interval(RUN_EVERY);
    loop {
        timer.tick().await;
        if let Err(err) = clean(state).await {
            error!("Cleanup failed: {}", err);
        }
    }
}

async fn clean(state: &runtime::AppState) -> Result<(), sqlx::Error> {
    // The advisory lock belongs to this connection. Closing the connection on
    // drop releases it, however we leave this function.
    let mut lock = state.db.acquire().await?;
    lock.close_on_drop();

    let locked = query_scalar!(r#"SELECT pg_try_advisory_lock($1) AS "locked!""#, LOCK_KEY)
        .fetch_one(&mut *lock)
        .await?;
    if !locked {
        info!("Another cleanup is running, skipping this round");
        return Ok(());
    }

    expire_encrypted(state, &mut lock).await?;
    // Expired pastes go first, so they count towards the space we need
    make_room(state, &mut lock).await
}

async fn expired_encrypted(db: &mut PgConnection, limit: i64) -> Result<Vec<String>, sqlx::Error> {
    query_scalar!(
        r#"
        SELECT paste_id FROM pastebin
        WHERE encrypted AND last_seen < now() - interval '90 days'
        ORDER BY last_seen
        LIMIT $1
        "#,
        limit
    )
    .fetch_all(db)
    .await
}

async fn expire_encrypted(
    state: &runtime::AppState,
    db: &mut PgConnection,
) -> Result<(), sqlx::Error> {
    if state.config.cleanup_dry_run {
        let ids = expired_encrypted(db, i64::MAX).await?;
        info!(
            "Dry run: would expire {} encrypted paste(s): {:?}",
            ids.len(),
            ids
        );
        return Ok(());
    }

    loop {
        let ids = expired_encrypted(db, BATCH_SIZE).await?;
        let mut deleted = 0;
        for paste_id in &ids {
            match Paste::delete_by_id(state, paste_id).await {
                Ok(()) => deleted += 1,
                Err(err) => error!("Failed to expire {}: {}", paste_id, err),
            }
        }

        if deleted > 0 {
            info!("Expired {} encrypted paste(s)", deleted);
        }
        // Nothing left, or nothing would delete: try again next round.
        if deleted == 0 {
            return Ok(());
        }
    }
}

/// Bytes the database knows about in the bucket. Google Drive pastes don't count.
async fn bucket_bytes(db: &mut PgConnection) -> Result<i64, sqlx::Error> {
    query_scalar!(
        r#"
        SELECT COALESCE(SUM(s3_content_length), 0)::bigint AS "bytes!"
        FROM pastebin
        WHERE gdrivedl IS NULL
        "#
    )
    .fetch_one(db)
    .await
}

/// Pastes that may be removed to save space, least loved first. Anything viewed
/// in the last 180 days is safe, and encrypted pastes follow their own rule.
async fn evictable(db: &mut PgConnection, limit: i64) -> Result<Vec<Candidate>, sqlx::Error> {
    query_as!(
        Candidate,
        r#"
        SELECT paste_id, s3_content_length FROM pastebin
        WHERE gdrivedl IS NULL
            AND NOT encrypted
            AND last_seen < now() - interval '180 days'
        ORDER BY views ASC, date ASC
        LIMIT $1
        "#,
        limit
    )
    .fetch_all(db)
    .await
}

/// The pastes a real run would remove to get `used` down to `max`, and the
/// bytes that would free up.
fn pick_until_fits(candidates: Vec<Candidate>, used: i64, max: i64) -> (Vec<String>, i64) {
    let mut ids = Vec::new();
    let mut freed = 0;
    for paste in candidates {
        if used - freed <= max {
            break;
        }
        freed += i64::from(paste.s3_content_length);
        ids.push(paste.paste_id);
    }
    (ids, freed)
}

async fn make_room(state: &runtime::AppState, db: &mut PgConnection) -> Result<(), sqlx::Error> {
    let max = state.config.cleanup_max_bytes;
    let mut used = bucket_bytes(db).await?;
    if used <= max {
        return Ok(());
    }

    if state.config.cleanup_space_dry_run {
        let (ids, freed) = pick_until_fits(evictable(db, i64::MAX).await?, used, max);
        info!(
            "Dry run: bucket holds {} bytes, over the {} byte cap. Would remove {} paste(s) to free {} bytes, starting with {:?}",
            used,
            max,
            ids.len(),
            freed,
            &ids[..ids.len().min(20)]
        );
        return Ok(());
    }

    let mut removed = 0;
    while used > max {
        let mut deleted = 0;
        for paste in evictable(db, BATCH_SIZE).await? {
            if used <= max {
                break;
            }
            match Paste::delete_by_id(state, &paste.paste_id).await {
                Ok(()) => {
                    deleted += 1;
                    used -= i64::from(paste.s3_content_length);
                }
                Err(err) => error!("Failed to remove {}: {}", paste.paste_id, err),
            }
        }

        // Nothing left to remove, or nothing would delete: try again next round.
        if deleted == 0 {
            break;
        }
        removed += deleted;
    }

    info!(
        "Removed {} paste(s) to save space, bucket now holds {} bytes",
        removed, used
    );
    if used > max {
        warn!("Bucket is still over the {} byte cap", max);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pastes(count: usize) -> Vec<Candidate> {
        (1..=count)
            .map(|n| Candidate {
                paste_id: format!("p{n}"),
                s3_content_length: 10,
            })
            .collect()
    }

    #[test]
    fn counts_only_the_pastes_it_picks() {
        let (ids, freed) = pick_until_fits(pastes(5), 100, 80);
        assert_eq!(ids, ["p1", "p2"]);
        assert_eq!(freed, 20);
    }

    #[test]
    fn reports_what_it_can_when_there_is_not_enough() {
        let (ids, freed) = pick_until_fits(pastes(2), 100, 0);
        assert_eq!(ids.len(), 2);
        assert_eq!(freed, 20);
    }
}
