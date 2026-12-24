//! Session fixtures shared by tests that exercise the session guards.
use salvo::prelude::*;
use salvo::session::{CookieStore, SessionHandler};
use tokio::sync::RwLock;

use super::applications::{Application, hash_token};
use super::models::{Auth, Group, User};

fn user(id: &str, group: &str) -> User {
    User {
        id: id.to_string(),
        username: id.to_string(),
        email: format!("{id}@test.com"),
        first_name: None,
        last_name: None,
        password: "hash".to_string(),
        groups: vec![Group {
            id: group.to_string(),
            name: group.to_string(),
            description: String::new(),
        }],
    }
}

/// Token of the application `Viewer`, which has the group `users`.
pub const VIEWER_TOKEN: &str = "mvt_viewer-token";
/// Token of an application with the same group that expired in 1970.
pub const EXPIRED_TOKEN: &str = "mvt_expired-token";

fn application(name: &str, token: &str, expires_at: Option<i64>) -> Application {
    Application {
        id: name.to_string(),
        name: name.to_string(),
        description: String::new(),
        token_hash: hash_token(token),
        token_hint: String::new(),
        groups: user("", "users").groups,
        created_at: 0,
        expires_at,
    }
}

struct LoginAs(Option<&'static str>);

#[async_trait]
impl Handler for LoginAs {
    async fn handle(
        &self,
        _req: &mut Request,
        depot: &mut Depot,
        _res: &mut Response,
        _ctrl: &mut FlowCtrl,
    ) {
        if let (Some(id), Some(session)) = (self.0, depot.session_mut()) {
            session.insert("userid", id).unwrap();
        }
    }
}

/// Fills the global `Auth`, once for all the tests.
pub fn ensure_auth() {
    let _ = crate::AUTH.set(RwLock::new(Auth {
        groups: user("", "users").groups,
        users: vec![
            user("admin", "admin"),
            user("metadata", "admin_metadata"),
            user("viewer", "users"),
        ],
        applications: vec![
            application("Viewer", VIEWER_TOKEN, None),
            application("Expired", EXPIRED_TOKEN, Some(1)),
        ],
        config_dir: String::new(),
    }));
}

/// Wraps `routes` with a real session holding `user_id`. The global `Auth`
/// knows the users `admin`, `metadata` and `viewer`; any other id behaves
/// like a user deleted while their session was still alive. The applications
/// are those of `VIEWER_TOKEN` and `EXPIRED_TOKEN`.
pub fn service_with_session(user_id: Option<&'static str>, routes: Router) -> Service {
    ensure_auth();
    let session = SessionHandler::builder(CookieStore::new(), &[7u8; 64])
        .build()
        .unwrap();
    Service::new(
        Router::new()
            .hoop(session)
            .hoop(LoginAs(user_id))
            .push(routes),
    )
}
