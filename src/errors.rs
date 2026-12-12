use crate::utils::not_found_response;
use axum::{
    extract::rejection::JsonRejection,
    http::{header::RETRY_AFTER, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde::Serialize;
use tracing::error;

#[derive(Debug, thiserror::Error)]
pub enum PastebinError {
    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("Storage error: {0}")]
    Storage(String),

    #[error("Authentication error: {0}")]
    Auth(String),

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Validation error: {0}")]
    Validation(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("External service error: {0}")]
    ExternalService(String),

    #[error("Payload too large: {0}")]
    TooBig(String),

    #[error("Too many requests: {0}")]
    TooMany(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

impl PastebinError {
    fn status_code(&self) -> StatusCode {
        match self {
            PastebinError::Database(_) => StatusCode::INTERNAL_SERVER_ERROR,
            PastebinError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            PastebinError::Auth(_) => StatusCode::UNAUTHORIZED,
            PastebinError::Forbidden(_) => StatusCode::FORBIDDEN,
            PastebinError::Validation(_) => StatusCode::BAD_REQUEST,
            PastebinError::NotFound(_) => StatusCode::NOT_FOUND,
            PastebinError::ExternalService(_) => StatusCode::BAD_GATEWAY,
            PastebinError::TooBig(_) => StatusCode::PAYLOAD_TOO_LARGE,
            PastebinError::TooMany(_) => StatusCode::TOO_MANY_REQUESTS,
            PastebinError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Log the errors that are our fault (the user-facing ones aren't logged).
    fn log(&self) {
        match self {
            PastebinError::Database(e) => {
                error!("Database error: {}", e);
            }
            PastebinError::Storage(e) => {
                error!("Storage error: {}", e);
            }
            PastebinError::Internal(e) => {
                error!("Internal error: {}", e);
            }
            PastebinError::ExternalService(e) => {
                error!("External service error: {}", e);
            }
            _ => {}
        }
    }

    /// True for errors whose details must not be shown to the client.
    fn is_internal(&self) -> bool {
        matches!(
            self,
            PastebinError::Database(_) | PastebinError::Storage(_) | PastebinError::Internal(_)
        )
    }

    /// Just the message, without the "Validation error: " style prefix.
    fn detail(&self) -> &str {
        match self {
            PastebinError::Database(_) => "",
            PastebinError::Storage(m)
            | PastebinError::Auth(m)
            | PastebinError::Forbidden(m)
            | PastebinError::Validation(m)
            | PastebinError::NotFound(m)
            | PastebinError::ExternalService(m)
            | PastebinError::TooBig(m)
            | PastebinError::TooMany(m)
            | PastebinError::Internal(m) => m,
        }
    }
}

impl IntoResponse for PastebinError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        self.log();

        // For internal errors, don't expose details to the client
        let message = if self.is_internal() {
            "Internal server error".to_string()
        } else {
            self.to_string()
        };

        if status == StatusCode::NOT_FOUND {
            return not_found_response();
        }

        (status, message).into_response()
    }
}

#[derive(Serialize)]
struct ApiErrorBody<'a> {
    success: bool,
    error: &'a str,
}

/// A JSON error response, the way the API reports every failure:
/// `{"success": false, "error": "..."}`
pub fn json_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(ApiErrorBody {
            success: false,
            error: message,
        }),
    )
        .into_response()
}

/// The error type for the JSON API routes. It has the same status codes as
/// PastebinError, but always answers in JSON (the website keeps its own
/// text/HTML errors), and can tell clients when to try again.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    /// Add a `Retry-After` header, in seconds.
    pub fn with_retry_after(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds);
        self
    }
}

impl From<PastebinError> for ApiError {
    fn from(err: PastebinError) -> Self {
        err.log();

        let message = if err.is_internal() {
            "Internal server error".to_string()
        } else {
            err.detail().to_string()
        };

        ApiError {
            status: err.status_code(),
            message,
            retry_after: None,
        }
    }
}

// A body that isn't valid JSON, is too big, has the wrong content type, etc.
impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        ApiError {
            status: rejection.status(),
            message: rejection.body_text(),
            retry_after: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = json_error(self.status, &self.message);

        if let Some(seconds) = self.retry_after {
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
        }

        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, extract::Json as JsonBody, routing::post, Router};

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn api_errors_are_json_with_the_right_status() {
        let response = ApiError::from(PastebinError::Auth("Invalid API token!".to_string())).into_response();

        assert_eq!(response.status(), 401);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert!(response.headers().get(RETRY_AFTER).is_none());
        assert_eq!(
            body_json(response).await,
            serde_json::json!({"success": false, "error": "Invalid API token!"})
        );
    }

    #[tokio::test]
    async fn rate_limit_errors_say_when_to_come_back() {
        let response = ApiError::from(PastebinError::TooMany("Eep slow down!".to_string()))
            .with_retry_after(1234)
            .into_response();

        assert_eq!(response.status(), 429);
        assert_eq!(response.headers()[RETRY_AFTER], "1234");
        assert_eq!(body_json(response).await["error"], "Eep slow down!");
    }

    #[tokio::test]
    async fn missing_pastes_are_json_not_the_html_404_page() {
        let response = ApiError::from(PastebinError::NotFound("Paste not found".to_string())).into_response();

        assert_eq!(response.status(), 404);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(body_json(response).await["error"], "Paste not found");
    }

    #[tokio::test]
    async fn internal_details_stay_hidden() {
        let secret = "connection to db.internal:5432 refused".to_string();
        for err in [
            PastebinError::Internal(secret.clone()),
            PastebinError::Storage(secret.clone()),
            PastebinError::Database(sqlx::Error::PoolTimedOut),
        ] {
            let response = ApiError::from(err).into_response();
            assert_eq!(response.status(), 500);
            assert_eq!(body_json(response).await["error"], "Internal server error");
        }
    }

    // The handlers take `Result<Json<T>, JsonRejection>` so a bad body ends up
    // as a JSON error too, instead of axum's plain text one.
    #[tokio::test]
    async fn bad_request_bodies_become_json_errors() {
        async fn handler(
            payload: Result<JsonBody<serde_json::Value>, JsonRejection>,
        ) -> Result<&'static str, ApiError> {
            let JsonBody(_) = payload?;
            Ok("ok")
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let app = Router::new().route("/", post(handler));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let response = reqwest::Client::new()
            .post(&url)
            .header("content-type", "application/json")
            .body("{ this is not json")
            .send()
            .await
            .unwrap();

        assert!(response.status().is_client_error());
        assert_eq!(response.headers()["content-type"], "application/json");
        let body: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(body["success"], false);
        assert!(!body["error"].as_str().unwrap().is_empty());
    }
}
