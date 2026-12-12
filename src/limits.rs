//! Request size and concurrency limits.
//!
//! The app runs on a small machine (256MB, one shared vCPU), and a request body
//! is fully buffered before the handler (and so Turnstile/CSRF checks) ever
//! runs. So only the routes that really take pastes get a big body limit, and
//! only a couple of those may be in flight at once.

use axum::{
    extract::{DefaultBodyLimit, Request},
    http::{header::RETRY_AFTER, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::MethodRouter,
};
use std::convert::Infallible;
use tokio::sync::Semaphore;

/// Largest body for every route that isn't a paste upload. Those only carry
/// a CSRF token, a title and some tags.
pub const SMALL_BODY_LIMIT: usize = 64 * 1024;

/// Largest body for a paste upload. 32MB is a lot of log!
pub const PASTE_BODY_LIMIT: usize = 32 * 1024 * 1024;

/// How many paste uploads may be processed at the same time. A max-size upload
/// can briefly hold roughly 100MB (the raw body, the decoded string and the
/// compressed copy), so on a 256MB machine this needs to stay small.
pub const MAX_CONCURRENT_UPLOADS: usize = 2;

static UPLOAD_PERMITS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_UPLOADS);

/// Wrap a route that takes pastes: the big body limit, plus the cap on how many
/// run at once. (A limit set on a route wins over the one set on the whole
/// router, so everything else keeps the small default.)
pub fn paste_upload<S>(route: MethodRouter<S>) -> MethodRouter<S>
where
    S: Clone + Send + Sync + 'static,
{
    route
        .layer::<_, Infallible>(middleware::from_fn(limit_uploads))
        .layer(DefaultBodyLimit::max(PASTE_BODY_LIMIT))
}

/// Middleware for paste upload routes: if too many uploads are already being
/// processed, say so right away instead of buffering yet another huge body.
pub async fn limit_uploads(req: Request, next: Next) -> Response {
    // The permit is held until the response is ready, which includes reading
    // the request body in the handler's extractors.
    let Ok(_permit) = UPLOAD_PERMITS.try_acquire() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(RETRY_AFTER, "5")],
            "Busy with other pastes right now, please try again in a few seconds!",
        )
            .into_response();
    };

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Bytes,
        routing::{get, post},
        Router,
    };

    async fn body_len(body: Bytes) -> String {
        body.len().to_string()
    }

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{}", addr)
    }

    async fn post_bytes(url: &str, size: usize) -> reqwest::Response {
        reqwest::Client::new()
            .post(url)
            .body(vec![b'x'; size])
            .send()
            .await
            .unwrap()
    }

    // main.rs relies on this: a small default for the whole router, with the
    // big limit set on just the upload routes.
    #[tokio::test]
    async fn route_limit_overrides_the_router_default() {
        let app = Router::new()
            .route("/small", post(body_len))
            .route("/big", post(body_len).layer(DefaultBodyLimit::max(1024)))
            .layer(DefaultBodyLimit::max(16));
        let base = serve(app).await;

        assert_eq!(post_bytes(&format!("{base}/small"), 10).await.status(), 200);
        assert_eq!(post_bytes(&format!("{base}/small"), 100).await.status(), 413);
        assert_eq!(post_bytes(&format!("{base}/big"), 500).await.status(), 200);
        assert_eq!(post_bytes(&format!("{base}/big"), 2000).await.status(), 413);
    }

    // GET and POST on one path, with the upload middleware on POST only, is
    // how /pastebin/ is wired up. Page loads must never be turned away.
    #[tokio::test]
    async fn busy_uploads_are_turned_away_but_gets_and_later_uploads_work() {
        let app = Router::new().route(
            "/up",
            get(|| async { "page" }).merge(paste_upload(post(body_len))),
        );
        let base = serve(app).await;
        let url = format!("{base}/up");

        // Use up every permit, as if that many uploads were in flight.
        let held = UPLOAD_PERMITS
            .acquire_many(MAX_CONCURRENT_UPLOADS as u32)
            .await
            .unwrap();

        let busy = post_bytes(&url, 10).await;
        assert_eq!(busy.status(), 503);
        assert_eq!(busy.headers()["retry-after"], "5");
        assert_eq!(reqwest::get(&url).await.unwrap().status(), 200);

        drop(held);
        assert_eq!(post_bytes(&url, 10).await.status(), 200);
    }
}
