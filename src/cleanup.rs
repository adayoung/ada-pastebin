//! Hourly housekeeping: removes encrypted pastes nobody has viewed for 90 days.

use crate::paste::Paste;
use crate::runtime;
use sqlx::{query_scalar, PgConnection};
use tokio::time::{interval, Duration};
use tracing::{error, info};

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

    expire_encrypted(state, &mut lock).await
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
