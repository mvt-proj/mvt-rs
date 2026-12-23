use crate::html::errors::ErrorTemplate;
use ::maplibre_legend::LegendError;
use bb8::RunError;
use bb8_redis::redis::RedisError;
use salvo::oapi::{self, Components, Operation};
use salvo::prelude::*;
use std::num::TryFromIntError;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum AppError {
    #[error("Error parsing params: {0}")]
    RequestParamError(String),

    #[error("Error parsing request: `{0}`")]
    SerdeJSONError(#[from] serde_json::Error),

    #[error("Failed to generate template")]
    AskamaRenderError(#[from] askama::Error),

    #[error("Error parsing header: `{0}`")]
    ParseHeaderError(#[from] salvo::http::header::InvalidHeaderValue),

    #[error("Error executing SQL: `{0}`")]
    SQLError(#[from] sqlx::Error),

    #[error("SQL Injection detected: {0}")]
    SqlInjectionError(String),

    #[error("Database Error: {0}")]
    DatabaseError(String),

    #[error("Migrate error: `{0}`")]
    MigrateError(#[from] sqlx::migrate::MigrateError),

    #[error("Basic Authentication error: {0}")]
    BasicAuthError(String),

    #[error("Conversion error: {0}")]
    ConversionError(String),

    #[error("User not found: {0}")]
    UserNotFoundError(String),

    #[error("Cache not found: {0}")]
    CacheNotFound(String),

    #[error("JWT encoding error: {0}")]
    JwtEncodeError(#[from] jsonwebtoken::errors::Error),

    #[error("Failed to hash password: `{0}`")]
    PasswordHashError(#[from] argon2::password_hash::Error),

    #[error("Redis pool error: {0}")]
    RedisPoolError(#[from] RunError<RedisError>),

    #[error("Redis error: {0}")]
    RedisError(#[from] RedisError),

    #[error("Conversion error")]
    Conversion(#[from] TryFromIntError),

    #[error("Error initializing 'Auth': {0}")]
    AuthInitializationError(String),

    #[error("Error initializing 'Catalog': {0}")]
    CatalogInitializationError(String),

    #[error("Error creating file or reading directory: {0}")]
    FileCreationError(#[from] tokio::io::Error),

    #[error("Error reading directory or file: {0}")]
    NotFound(String),

    #[error("User not found")]
    UserNotFound,

    #[error("Session not found")]
    SessionNotFound,

    #[error("Unauthorized access")]
    UnauthorizedAccess,

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    #[error("Invalid email or password")]
    InvalidCredentials,

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("Configuration error: {0}")]
    ConfigurationError(String),

    #[error("Internal server error: {0}")]
    InternalServerError(String),

    #[error("Service unavailable: {0}")]
    ServiceUnavailable(String),

    #[error("Timeout error")]
    TimeoutError,

    #[error("MapLibre legend error: {0}")]
    Legend(#[from] LegendError),

    #[error("Web error: {0}")]
    WebError(#[from] salvo::prelude::StatusError),

    #[error("HTTP client error: {0}")]
    HttpClientError(#[from] reqwest::Error),

    #[error("Lua plugin error: {0}")]
    PluginError(String),

    #[error("Too many distinct values: {0}")]
    TooManyDistinctValues(String),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn status_code(&self) -> StatusCode {
        match self {
            // Self::UnauthorizedAccess => StatusCode::UNAUTHORIZED,
            Self::UnauthorizedAccess | Self::InvalidCredentials => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::UserNotFound
            | Self::UserNotFoundError(_)
            | Self::NotFound(_)
            | Self::CacheNotFound(_) => StatusCode::NOT_FOUND,
            Self::InvalidInput(_) | Self::SqlInjectionError(_) | Self::RequestParamError(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::TimeoutError => StatusCode::REQUEST_TIMEOUT,
            Self::ServiceUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::TooManyDistinctValues(_) => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

// Required by `#[endpoint]` (salvo-oapi) wherever a handler returns
// `AppResult<T>` other than `AppResult<()>` with no other error branch —
// `Result<(), E>`'s blanket `EndpointOutRegister` impl requires `E` to
// implement it too. Mirrors `status_code()`'s mapping so the generated
// OpenAPI document lists the same statuses handlers can actually return.
impl oapi::EndpointOutRegister for AppError {
    fn register(_components: &mut Components, operation: &mut Operation) {
        for (code, description) in [
            (
                StatusCode::BAD_REQUEST,
                "Invalid input, request parameters, or a rejected SQL-injection attempt.",
            ),
            (StatusCode::UNAUTHORIZED, "Missing or invalid credentials."),
            (
                StatusCode::FORBIDDEN,
                "Authenticated but not permitted to perform this action.",
            ),
            (
                StatusCode::NOT_FOUND,
                "The requested resource does not exist.",
            ),
            (
                StatusCode::CONFLICT,
                "The request conflicts with existing state.",
            ),
            (StatusCode::REQUEST_TIMEOUT, "The request timed out."),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "A dependency is temporarily unavailable.",
            ),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                "The field's estimated cardinality exceeds what can be returned.",
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "An unexpected server error occurred.",
            ),
        ] {
            operation
                .responses
                .insert(code.as_str(), oapi::Response::new(description));
        }
    }
}

#[async_trait]
impl Writer for AppError {
    async fn write(mut self, req: &mut Request, _depot: &mut Depot, res: &mut Response) {
        let status = self.status_code();
        let error_message = self.to_string();

        tracing::error!(error = %self, status = status.as_u16(), "request failed");

        let prefers_html = req
            .headers()
            .get("accept")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.contains("text/html"))
            .unwrap_or(false);

        res.status_code(status);

        if prefers_html {
            let template = ErrorTemplate {
                status: status.as_u16(),
                message: error_message,
            };
            res.render(Text::Html(template.render_or_fallback()));
        } else {
            let error_type = if cfg!(debug_assertions) {
                format!("{:?}", self)
            } else {
                status.canonical_reason().unwrap_or("error").to_string()
            };

            res.render(Json(serde_json::json!({
                "status": status.as_u16(),
                "error": error_message,
                "type": error_type
            })));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_distinct_values_maps_to_422() {
        let err = AppError::TooManyDistinctValues("estimate 500000 exceeds limit 300".into());
        assert_eq!(err.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
