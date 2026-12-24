use salvo::http::header::{CACHE_CONTROL, HeaderValue};
use salvo::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    auth::{ApplicationInput, ApplicationView, application_views},
    config::applications::get_last_uses,
    error::{AppError, AppResult},
    get_auth,
};

#[handler]
pub async fn list(res: &mut Response) -> AppResult<()> {
    let last_uses = get_last_uses(None).await?;
    let auth = get_auth().await.read().await;
    res.render(Json(application_views(&auth, &last_uses)));
    Ok(())
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
struct NewApplicationRequest {
    name: String,
    description: Option<String>,
    groups: Vec<String>,
    expires_on: Option<String>,
}

#[derive(Serialize)]
struct CreatedApplication {
    #[serde(flatten)]
    application: ApplicationView,
    token: String,
}

/// The only response that carries the token.
#[handler]
pub async fn create(res: &mut Response, data: NewApplicationRequest) -> AppResult<()> {
    let input = ApplicationInput {
        name: data.name,
        description: data.description.unwrap_or_default(),
        groups: data.groups,
        expires_on: data.expires_on,
    };
    let mut auth = get_auth().await.write().await;
    let (application, token) = auth.create_application(input, None).await?;

    res.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res.render(Json(CreatedApplication {
        application: application.view(None),
        token,
    }));
    Ok(())
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
struct UpdateApplicationRequest {
    #[salvo(extract(source(from = "param")))]
    id: String,
    name: String,
    description: Option<String>,
    groups: Vec<String>,
    expires_on: Option<String>,
}

/// Replaces everything but the token: a missing `expires_on` removes the
/// expiry date.
#[handler]
pub async fn update(res: &mut Response, data: UpdateApplicationRequest) -> AppResult<()> {
    let input = ApplicationInput {
        name: data.name,
        description: data.description.unwrap_or_default(),
        groups: data.groups,
        expires_on: data.expires_on,
    };
    let last_use = get_last_uses(None).await?.get(&data.id).copied();
    let mut auth = get_auth().await.write().await;
    let updated = auth.update_application(&data.id, input, None).await?;
    res.render(Json(updated.view(last_use)));
    Ok(())
}

#[handler]
pub async fn delete(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    let mut auth = get_auth().await.write().await;
    auth.revoke_application(&id, None).await?;
    res.render(Json(serde_json::json!({ "deleted": true })));
    Ok(())
}
