//! Session fixtures shared by tests that exercise the session guards.
use salvo::prelude::*;
use salvo::session::{CookieStore, SessionHandler};
use tokio::sync::RwLock;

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

/// Wraps `routes` with a real session holding `user_id`. The global `Auth`
/// knows the users `admin`, `metadata` and `viewer`; any other id behaves
/// like a user deleted while their session was still alive.
pub fn service_with_session(user_id: Option<&'static str>, routes: Router) -> Service {
    let _ = crate::AUTH.set(RwLock::new(Auth {
        groups: vec![],
        users: vec![
            user("admin", "admin"),
            user("metadata", "admin_metadata"),
            user("viewer", "users"),
        ],
        config_dir: String::new(),
    }));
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
