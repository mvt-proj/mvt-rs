use std::collections::HashMap;

use askama::Template;
use salvo::prelude::*;

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorTemplate {
    pub status: u16,
    pub message: String,
    pub lang: String,
    pub home_label: String,
}

impl ErrorTemplate {
    pub fn new(status: StatusCode, message: String, depot: &Depot) -> Self {
        let text = |key: &str| {
            depot
                .get::<HashMap<String, String>>("translate")
                .ok()
                .and_then(|translate| translate.get(key).cloned())
        };
        Self {
            status: status.as_u16(),
            message,
            lang: text("lang-code").unwrap_or_else(|| "en-US".to_string()),
            home_label: text("back-to-home").unwrap_or_else(|| "Back to Home".to_string()),
        }
    }

    pub fn render_or_fallback(&self) -> String {
        match self.render() {
            Ok(html) => html,
            Err(_) => format!("Error {}: {}", self.status, self.message),
        }
    }
}

#[handler]
pub async fn handle_errors(depot: &mut Depot, res: &mut Response, ctrl: &mut FlowCtrl) {
    if let Some(status) = res.status_code
        && (status.is_client_error() || status.is_server_error())
    {
        let template = ErrorTemplate::new(
            status,
            status.canonical_reason().unwrap_or("Error").to_string(),
            depot,
        );

        if let Ok(html) = template.render() {
            res.render(Text::Html(html));
            ctrl.skip_rest();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    #[test]
    fn error_page_uses_the_language_of_the_request() {
        let mut depot = Depot::new();
        let page = |depot: &Depot| {
            ErrorTemplate::new(StatusCode::NOT_FOUND, "Not Found".to_string(), depot)
                .render_or_fallback()
        };
        assert!(page(&depot).contains("Back to Home"));

        depot.insert("translate", I18n::new().get_all_translations("es-AR"));
        let html = page(&depot);
        assert!(html.contains("Volver al inicio") && html.contains(r#"lang="es-AR""#));
    }
}
