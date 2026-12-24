use askama::Template;
use salvo::http::header::{CACHE_CONTROL, HeaderValue};
use salvo::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    auth::{
        Application, ApplicationInput, ApplicationView, Auth, InvalidApplication,
        application_views, is_selectable,
    },
    config::applications::get_last_uses,
    error::{AppError, AppResult},
    get_auth,
    html::utils::{BaseTemplateData, make_base},
    is_cluster_owner,
};

#[derive(Template)]
#[template(path = "admin/applications/applications.html")]
struct ListApplicationsTemplate {
    applications: Vec<ApplicationView>,
    /// `client` instances exist and don't report the uses they serve.
    has_clients: bool,
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "admin/applications/new.html")]
struct NewApplicationTemplate {
    form: FormView,
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "admin/applications/edit.html")]
struct EditApplicationTemplate {
    id: String,
    form: FormView,
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "admin/applications/created.html")]
struct CreatedApplicationTemplate {
    name: String,
    token: String,
    base: BaseTemplateData,
}

/// Form contents: the stored application, or what was typed if it was invalid.
struct FormView {
    name: String,
    description: String,
    expires_on: String,
    /// Groups that can be chosen, and whether each one is.
    groups: Vec<(String, bool)>,
    error: Option<&'static str>,
}

impl FormView {
    fn new(auth: &Auth, input: ApplicationInput, error: Option<InvalidApplication>) -> Self {
        Self {
            groups: auth
                .groups
                .iter()
                .filter(|group| is_selectable(group))
                .map(|group| (group.name.clone(), input.groups.contains(&group.name)))
                .collect(),
            name: input.name,
            description: input.description,
            expires_on: input.expires_on.unwrap_or_default(),
            error: error.map(error_key),
        }
    }
}

fn error_key(error: InvalidApplication) -> &'static str {
    match error {
        InvalidApplication::BlankName => "app-error-blank-name",
        InvalidApplication::DuplicateName => "app-error-duplicate-name",
        InvalidApplication::NoGroups => "app-error-no-groups",
        InvalidApplication::UnknownGroup => "app-error-unknown-group",
        InvalidApplication::InvalidDate => "app-error-invalid-date",
        InvalidApplication::PastDate => "app-error-past-date",
    }
}

/// Everything is optional so that an incomplete form comes back with its error
/// instead of a generic page.
#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
struct ApplicationForm {
    id: Option<String>,
    name: Option<String>,
    description: Option<String>,
    groups: Option<Vec<String>>,
    expires_on: Option<String>,
}

impl ApplicationForm {
    fn into_input(self) -> ApplicationInput {
        ApplicationInput {
            name: self.name.unwrap_or_default(),
            description: self.description.unwrap_or_default(),
            groups: self.groups.unwrap_or_default(),
            expires_on: self.expires_on,
        }
    }
}

fn stored_input(application: &Application) -> ApplicationInput {
    ApplicationInput {
        name: application.name.clone(),
        description: application.description.clone(),
        groups: application.group_names(),
        expires_on: application.expires_on(),
    }
}

/// The only page that shows the token, so nothing may keep a copy of it.
fn render_created(
    res: &mut Response,
    base: BaseTemplateData,
    name: String,
    token: String,
) -> AppResult<()> {
    res.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let template = CreatedApplicationTemplate { name, token, base };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn list_applications(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let last_uses = get_last_uses(None).await?;
    let template = ListApplicationsTemplate {
        applications: application_views(&*get_auth().await.read().await, &last_uses),
        has_clients: is_cluster_owner(),
        base,
    };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn new_application_page(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let auth = get_auth().await.read().await;
    let form = FormView::new(&auth, ApplicationInput::default(), None);
    res.render(Text::Html(NewApplicationTemplate { form, base }.render()?));
    Ok(())
}

#[handler]
pub async fn edit_application_page(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    let auth = get_auth().await.read().await;
    let input = stored_input(auth.application_by_id(&id)?);
    let form = FormView::new(&auth, input, None);
    res.render(Text::Html(
        EditApplicationTemplate { id, form, base }.render()?,
    ));
    Ok(())
}

#[handler]
pub async fn create_application(
    res: &mut Response,
    depot: &mut Depot,
    form: ApplicationForm,
) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let input = form.into_input();
    let mut auth = get_auth().await.write().await;

    let error = match auth.check_application(None, &input) {
        Err(error) => error,
        Ok(_) => match auth.create_application(input.clone(), None).await {
            Ok((application, token)) => {
                return render_created(res, base, application.name, token);
            }
            // Taken in another instance after our last sync.
            Err(AppError::Conflict(_)) => InvalidApplication::DuplicateName,
            Err(error) => return Err(error),
        },
    };

    let form = FormView::new(&auth, input, Some(error));
    res.status_code(StatusCode::BAD_REQUEST);
    res.render(Text::Html(NewApplicationTemplate { form, base }.render()?));
    Ok(())
}

#[handler]
pub async fn update_application(
    res: &mut Response,
    depot: &mut Depot,
    form: ApplicationForm,
) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let id = form
        .id
        .clone()
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    let input = form.into_input();
    let mut auth = get_auth().await.write().await;
    auth.application_by_id(&id)?;

    let error = match auth.check_application(Some(&id), &input) {
        Err(error) => error,
        Ok(_) => match auth.update_application(&id, input.clone(), None).await {
            Ok(_) => {
                res.render(Redirect::other("/admin/applications"));
                return Ok(());
            }
            Err(AppError::Conflict(_)) => InvalidApplication::DuplicateName,
            Err(error) => return Err(error),
        },
    };

    let form = FormView::new(&auth, input, Some(error));
    res.status_code(StatusCode::BAD_REQUEST);
    res.render(Text::Html(
        EditApplicationTemplate { id, form, base }.render()?,
    ));
    Ok(())
}

#[handler]
pub async fn revoke_application(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    let mut auth = get_auth().await.write().await;
    auth.revoke_application(&id, None).await?;
    res.render(Redirect::other("/admin/applications"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{auth::Group, i18n::I18n};

    const LANGS: [&str; 6] = ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"];

    fn base(lang: &str) -> BaseTemplateData {
        BaseTemplateData {
            is_auth: true,
            is_admin: true,
            translate: I18n::new().get_all_translations(lang),
            version: "0.0.0-test",
        }
    }

    fn group(name: &str) -> Group {
        Group {
            id: name.to_string(),
            name: name.to_string(),
            description: String::new(),
        }
    }

    fn application(name: &str) -> Application {
        Application {
            id: "app-1".to_string(),
            name: name.to_string(),
            description: "Public \"viewer\"".to_string(),
            token_hash: "secret-hash".to_string(),
            token_hint: "mvt_abcd".to_string(),
            groups: vec![group("parcels")],
            created_at: 0,
            expires_at: Some(1_577_923_200),
        }
    }

    fn auth() -> Auth {
        Auth {
            groups: ["admin", "admin_metadata", "parcels", "works"]
                .map(group)
                .to_vec(),
            users: vec![],
            applications: vec![application("Viewer")],
            config_dir: String::new(),
        }
    }

    fn list(lang: &str, name: &str, last_use: Option<i64>, has_clients: bool) -> String {
        ListApplicationsTemplate {
            applications: vec![application(name).view(last_use)],
            has_clients,
            base: base(lang),
        }
        .render()
        .unwrap()
    }

    fn edit(lang: &str, name: &str, error: Option<InvalidApplication>) -> String {
        EditApplicationTemplate {
            id: "app-1".to_string(),
            form: FormView::new(&auth(), stored_input(&application(name)), error),
            base: base(lang),
        }
        .render()
        .unwrap()
    }

    fn new(lang: &str, input: ApplicationInput, error: Option<InvalidApplication>) -> String {
        NewApplicationTemplate {
            form: FormView::new(&auth(), input, error),
            base: base(lang),
        }
        .render()
        .unwrap()
    }

    async fn created(lang: &str, name: &str) -> (Response, String) {
        use salvo::test::ResponseExt;
        let mut res = Response::new();
        render_created(
            &mut res,
            base(lang),
            name.to_string(),
            "mvt_the-token".to_string(),
        )
        .unwrap();
        let html = res.take_string().await.unwrap();
        (res, html)
    }

    #[tokio::test]
    async fn every_page_renders_in_every_language() {
        for lang in LANGS {
            let title = &base(lang).translate["applications"];
            assert!(list(lang, "Viewer", None, true).contains(title.as_str()));
            assert!(edit(lang, "Viewer", None).contains(r#"value="Viewer""#));
            assert!(new(lang, ApplicationInput::default(), None).contains("parcels"));
            assert!(created(lang, "Viewer").await.1.contains("mvt_the-token"));
        }
    }

    #[test]
    fn the_list_shows_state_and_never_the_hash() {
        let html = list("en-US", "Viewer", Some(0), false);
        for expected in [
            "Viewer",
            "mvt_abcd",
            "parcels",
            "2020-01-01",
            "Expired",
            "1970-01-01T00:00:00Z",
            "/admin/applications/edit/app-1",
            "/admin/applications/delete/app-1",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        assert!(!html.contains("secret-hash"));

        let note = &base("en-US").translate["app-client-uses"];
        assert!(!html.contains(note.as_str()));
        assert!(list("en-US", "Viewer", None, true).contains(note.as_str()));
    }

    #[tokio::test]
    async fn names_are_escaped() {
        let name = r#""><script>x</script>"#;
        for html in [
            list("en-US", name, None, false),
            edit("en-US", name, None),
            created("en-US", name).await.1,
        ] {
            assert!(html.contains("script"));
            assert!(!html.contains(name) && !html.contains("<script>x"));
        }
    }

    #[test]
    fn administrator_groups_are_not_offered() {
        let html = new("en-US", ApplicationInput::default(), None);
        assert!(html.contains(r#"value="works""#));
        assert!(!html.contains(r#"value="admin""#));
        assert!(!html.contains(r#"value="admin_metadata""#));
    }

    #[test]
    fn an_invalid_form_keeps_what_was_typed() {
        let typed = ApplicationInput {
            name: "My map".to_string(),
            description: "For the city".to_string(),
            groups: vec!["works".to_string()],
            expires_on: Some("2020-05-04".to_string()),
        };
        let html = new("en-US", typed, Some(InvalidApplication::PastDate));
        for expected in [
            r#"value="My map""#,
            r#"value="For the city""#,
            r#"value="2020-05-04""#,
            r#"value="works" selected"#,
            r#"role="alert""#,
            // Otherwise the next page would announce it as saved.
            "removeItem('mvt-toast-pending')",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        assert!(!html.contains(r#"value="parcels" selected"#));
    }

    #[test]
    fn every_error_has_a_text_in_every_language() {
        use InvalidApplication::*;
        for lang in LANGS {
            let text = base(lang).translate;
            for error in [
                BlankName,
                DuplicateName,
                NoGroups,
                UnknownGroup,
                InvalidDate,
                PastDate,
            ] {
                assert!(text.contains_key(error_key(error)), "{lang}: {error:?}");
            }
        }
    }

    #[tokio::test]
    async fn the_page_with_the_token_is_not_stored() {
        let (res, html) = created("en-US", "Viewer").await;
        assert_eq!(res.headers()["cache-control"], "no-store");
        assert_eq!(html.matches("mvt_the-token").count(), 1);
        assert!(html.contains("copyToClipboard"));
    }
}
