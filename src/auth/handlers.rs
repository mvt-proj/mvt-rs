use salvo::jwt_auth::{ConstDecoder, HeaderFinder, JwtAuth};
use salvo::prelude::*;
use salvo::session::Session;

use crate::error::{AppError, AppResult};
use crate::{get_auth, get_jwt_secret};

use super::models::{AuthorizeState, ChangePassword, JwtClaims, Login, User};

#[handler]
pub async fn validate_token(depot: &mut Depot, res: &mut Response) {
    match depot.jwt_auth_state() {
        JwtAuthState::Authorized => {
            // let token = depot.jwt_auth_token().unwrap();
            // println!("TOKEN: {}", token);
        }
        JwtAuthState::Unauthorized => {
            let state = AuthorizeState {
                message: "Unauthorized".to_string(),
                status_code: 401,
            };
            res.status_code(StatusCode::UNAUTHORIZED);
            res.render(Json(&state));
        }
        JwtAuthState::Forbidden => {
            let state = AuthorizeState {
                message: "Forbidden".to_string(),
                status_code: 403,
            };
            res.status_code(StatusCode::FORBIDDEN);
            res.render(Json(&state));
        }
    }
}

/// Whether the session belongs to a user that still exists and satisfies
/// `predicate`. Anything else (no session, a user deleted while their session
/// was alive) is `false`, so the guards built on it deny by default.
async fn session_user_matches(depot: &mut Depot, predicate: impl Fn(&User) -> bool) -> bool {
    let Some(user_id) = depot
        .session_mut()
        .and_then(|session| session.get::<String>("userid"))
    else {
        return false;
    };
    let auth = get_auth().await.read().await;
    auth.get_user_by_id(&user_id).is_some_and(predicate)
}

#[handler]
pub async fn require_user_admin(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    if !session_user_matches(depot, User::is_admin).await {
        res.render(Redirect::other("/admin"));
    }
    Ok(())
}

#[handler]
pub async fn require_api_admin(depot: &mut Depot) -> AppResult<()> {
    let is_admin = depot
        .jwt_auth_data::<JwtClaims>()
        .is_some_and(|data| data.claims.is_admin());

    if is_admin {
        Ok(())
    } else {
        Err(AppError::Forbidden("Admin privileges required".to_string()))
    }
}

#[handler]
pub async fn require_user_metadata_admin(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    if !session_user_matches(depot, User::is_metadata_admin).await {
        res.render(Redirect::other("/admin"));
    }
    Ok(())
}

#[handler]
pub async fn require_api_metadata_admin(depot: &mut Depot) -> AppResult<()> {
    let is_metadata_admin = depot
        .jwt_auth_data::<JwtClaims>()
        .is_some_and(|data| data.claims.is_metadata_admin());

    if is_metadata_admin {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "Metadata admin privileges required".to_string(),
        ))
    }
}

pub fn jwt_auth_handler() -> JwtAuth<JwtClaims, ConstDecoder> {
    let jwt_secret = get_jwt_secret();

    // jwt_secret is validated (>= 32 chars) at startup, so this cannot fail at runtime.
    let decoder = ConstDecoder::from_secret(jwt_secret.as_bytes())
        .expect("invalid JWT secret: could not build HS256 decoding key");

    JwtAuth::new(decoder)
        .finders(vec![Box::new(HeaderFinder::new())])
        .force_passed(true)
}

#[handler]
pub async fn login(res: &mut Response, depot: &mut Depot, data: Login) -> AppResult<()> {
    let auth = get_auth().await.read().await;

    let user = auth.get_user_by_email_and_password(&data.email, &data.password)?;

    let mut session = Session::new();
    session
        .insert("userid", user.id.clone())
        .map_err(|e| AppError::InternalServerError(e.to_string()))?;
    depot.set_session(session);

    res.render(Redirect::other("/"));
    Ok(())
}

#[handler]
pub async fn logout(depot: &mut Depot, res: &mut Response) -> AppResult<()> {
    if let Some(session) = depot.session_mut() {
        session.remove("userid");
        // session.destroy();
    }
    res.render(Redirect::other("/"));
    Ok(())
}

#[handler]
pub async fn session_auth_handler(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    if !session_user_matches(depot, |_| true).await {
        res.render(Redirect::other("/login"));
    }
    Ok(())
}

#[handler]
pub async fn change_password(
    depot: &mut Depot,
    res: &mut Response,
    data: ChangePassword,
) -> AppResult<()> {
    let user_id = depot
        .session_mut()
        .and_then(|session| session.get::<String>("userid"))
        .ok_or(AppError::SessionNotFound);

    if let Err(err) = user_id {
        res.status_code(StatusCode::CONFLICT);
        return Err(err);
    }

    let user_id = user_id?;
    let mut auth = get_auth().await.write().await;

    let user = auth
        .get_user_by_id(&user_id)
        .ok_or(AppError::UserNotFoundError(user_id.clone()));

    if let Err(err) = user {
        res.status_code(StatusCode::NOT_FOUND);
        return Err(err);
    }

    let mut user = user?.clone();
    let new_password = auth.get_encrypt_psw(data.password.to_string())?;
    user.password = new_password;
    auth.update_user(user).await?;

    res.render(Redirect::other("/"));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{EncodingKey, Header, encode};
    use salvo::test::TestClient;
    use time::{Duration, OffsetDateTime};

    fn ensure_jwt_secret() {
        // `jsonwebtoken` 10.4 requires a process-level `CryptoProvider` before any
        // encode/decode call. Cargo feature unification pulls in both `rust_crypto`
        // (this crate's declared choice) and `aws_lc_rs` (via salvo's default
        // `jwt-auth` feature), so the crate can't auto-select one and panics unless
        // we install a provider explicitly. This mirrors what production code needs
        // too (see concern in task report) but is scoped here to keep this task's
        // diff minimal.
        let _ = jsonwebtoken::crypto::CryptoProvider::install_default(
            &jsonwebtoken::crypto::rust_crypto::DEFAULT_PROVIDER,
        );
        let _ = crate::JWT_SECRET.set("test-only-secret-not-used-in-prod".to_string());
    }

    fn sign_token(groups: Vec<String>) -> String {
        ensure_jwt_secret();
        let claims = JwtClaims {
            id: "1".to_string(),
            username: "tester".to_string(),
            email: "tester@test.com".to_string(),
            groups,
            exp: (OffsetDateTime::now_utc() + Duration::hours(1)).unix_timestamp(),
        };
        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(crate::get_jwt_secret().as_bytes()).unwrap(),
        )
        .unwrap()
    }

    fn protected_router() -> Router {
        #[handler]
        async fn ok(res: &mut Response) {
            res.render("ok");
        }

        Router::new()
            .hoop(jwt_auth_handler())
            .hoop(require_api_admin)
            .get(ok)
    }

    #[tokio::test]
    async fn require_api_admin_allows_admin_token() {
        let token = sign_token(vec!["admin".to_string()]);
        let service = Service::new(protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .bearer_auth(token)
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::OK);
    }

    #[tokio::test]
    async fn require_api_admin_rejects_non_admin_token() {
        let token = sign_token(vec!["users".to_string()]);
        let service = Service::new(protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .bearer_auth(token)
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn require_api_admin_rejects_missing_token() {
        ensure_jwt_secret();
        let service = Service::new(protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn application_tokens_do_not_open_the_admin_api() {
        ensure_jwt_secret();
        for router in [protected_router(), metadata_protected_router()] {
            let service = crate::auth::test_support::service_with_session(None, router);
            let res = TestClient::get("http://127.0.0.1:5800/")
                .bearer_auth(crate::auth::test_support::VIEWER_TOKEN)
                .send(&service)
                .await;
            assert_eq!(res.status_code.unwrap(), StatusCode::FORBIDDEN);
        }
    }

    fn metadata_protected_router() -> Router {
        #[handler]
        async fn ok(res: &mut Response) {
            res.render("ok");
        }

        Router::new()
            .hoop(jwt_auth_handler())
            .hoop(require_api_metadata_admin)
            .get(ok)
    }

    #[tokio::test]
    async fn require_api_metadata_admin_allows_admin_group() {
        let token = sign_token(vec!["admin".to_string()]);
        let service = Service::new(metadata_protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .bearer_auth(token)
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::OK);
    }

    #[tokio::test]
    async fn require_api_metadata_admin_allows_admin_metadata_group() {
        let token = sign_token(vec!["admin_metadata".to_string()]);
        let service = Service::new(metadata_protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .bearer_auth(token)
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::OK);
    }

    #[tokio::test]
    async fn require_api_metadata_admin_rejects_other_group() {
        let token = sign_token(vec!["users".to_string()]);
        let service = Service::new(metadata_protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .bearer_auth(token)
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn require_api_metadata_admin_rejects_missing_token() {
        ensure_jwt_secret();
        let service = Service::new(metadata_protected_router());
        let res = TestClient::get("http://127.0.0.1:5800/")
            .send(&service)
            .await;
        assert_eq!(res.status_code.unwrap(), StatusCode::FORBIDDEN);
    }

    /// Status and `Location` a guard answers with for a session of `user_id`.
    async fn guard_outcome(
        user_id: Option<&'static str>,
        guard: impl Handler,
    ) -> (StatusCode, Option<String>) {
        #[handler]
        async fn ok(res: &mut Response) {
            res.render("ok");
        }

        let service = crate::auth::test_support::service_with_session(
            user_id,
            Router::new().hoop(guard).get(ok),
        );
        let res = TestClient::get("http://127.0.0.1:5800/")
            .send(&service)
            .await;
        let location = res
            .headers()
            .get("location")
            .map(|v| v.to_str().unwrap().to_string());
        (res.status_code.unwrap(), location)
    }

    fn redirect_to(path: &str) -> (StatusCode, Option<String>) {
        (StatusCode::SEE_OTHER, Some(path.to_string()))
    }

    #[tokio::test]
    async fn require_user_admin_lets_only_admins_through() {
        assert_eq!(
            guard_outcome(Some("admin"), require_user_admin).await,
            (StatusCode::OK, None)
        );
        assert_eq!(
            guard_outcome(Some("viewer"), require_user_admin).await,
            redirect_to("/admin")
        );
    }

    #[tokio::test]
    async fn require_user_admin_rejects_a_deleted_user_with_a_live_session() {
        assert_eq!(
            guard_outcome(Some("deleted"), require_user_admin).await,
            redirect_to("/admin")
        );
    }

    #[tokio::test]
    async fn require_user_admin_rejects_an_anonymous_session() {
        assert_eq!(
            guard_outcome(None, require_user_admin).await,
            redirect_to("/admin")
        );
    }

    #[tokio::test]
    async fn require_user_metadata_admin_accepts_metadata_admins() {
        assert_eq!(
            guard_outcome(Some("metadata"), require_user_metadata_admin).await,
            (StatusCode::OK, None)
        );
    }

    #[tokio::test]
    async fn require_user_metadata_admin_rejects_a_deleted_user_with_a_live_session() {
        assert_eq!(
            guard_outcome(Some("deleted"), require_user_metadata_admin).await,
            redirect_to("/admin")
        );
    }

    #[tokio::test]
    async fn session_auth_handler_accepts_existing_users() {
        assert_eq!(
            guard_outcome(Some("viewer"), session_auth_handler).await,
            (StatusCode::OK, None)
        );
    }

    #[tokio::test]
    async fn session_auth_handler_sends_a_deleted_user_to_login() {
        assert_eq!(
            guard_outcome(Some("deleted"), session_auth_handler).await,
            redirect_to("/login")
        );
    }

    #[test]
    fn is_metadata_admin_true_for_admin_group() {
        let user = crate::auth::models::User {
            id: "u1".to_string(),
            username: "tester".to_string(),
            email: "tester@test.com".to_string(),
            first_name: None,
            last_name: None,
            password: "hash".to_string(),
            groups: vec![crate::auth::models::Group {
                id: "admin".to_string(),
                name: "admin".to_string(),
                description: String::new(),
            }],
        };
        assert!(user.is_metadata_admin());
    }

    #[test]
    fn is_metadata_admin_true_for_admin_metadata_group() {
        let user = crate::auth::models::User {
            id: "u1".to_string(),
            username: "tester".to_string(),
            email: "tester@test.com".to_string(),
            first_name: None,
            last_name: None,
            password: "hash".to_string(),
            groups: vec![crate::auth::models::Group {
                id: "admin_metadata".to_string(),
                name: "admin_metadata".to_string(),
                description: String::new(),
            }],
        };
        assert!(user.is_metadata_admin());
    }

    #[test]
    fn is_metadata_admin_false_for_other_group() {
        let user = crate::auth::models::User {
            id: "u1".to_string(),
            username: "tester".to_string(),
            email: "tester@test.com".to_string(),
            first_name: None,
            last_name: None,
            password: "hash".to_string(),
            groups: vec![crate::auth::models::Group {
                id: "users".to_string(),
                name: "users".to_string(),
                description: String::new(),
            }],
        };
        assert!(!user.is_metadata_admin());
    }
}
