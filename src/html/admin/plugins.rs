use askama::Template;
use salvo::prelude::*;

use crate::{
    config,
    error::{AppError, AppResult},
    get_cf_pool, get_plugin_registry,
    html::utils::{BaseTemplateData, make_base},
    plugins::PluginInfo,
};

#[derive(Template)]
#[template(path = "admin/plugins.html")]
struct PluginsTemplate {
    base: BaseTemplateData,
    plugins: Vec<PluginInfo>,
}

#[handler]
pub async fn index(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let registry = get_plugin_registry();
    let plugins = registry.list_plugins_with_status();

    let template = PluginsTemplate { base, plugins };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn toggle(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let key = req
        .param::<String>("key")
        .ok_or(AppError::RequestParamError("key".to_string()))?;

    let registry = get_plugin_registry();
    let new_state = !registry.is_plugin_enabled(&key);

    config::plugins::set_plugin_enabled(Some(get_cf_pool()), &key, new_state).await?;
    registry.set_plugin_enabled(&key, new_state);

    res.render(Redirect::other("/admin/plugins"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    #[test]
    fn every_locale_translates_the_action_toasts() {
        let i18n = I18n::new();
        for lang in ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"] {
            let translations = i18n.get_all_translations(lang);
            for key in ["toast-deleted", "toast-cache-cleared", "toast-updated"] {
                assert!(
                    translations.get(key).is_some_and(|text| text != key),
                    "{lang} lacks {key}"
                );
            }
        }
    }

    #[test]
    fn delete_modal_and_plugin_toggle_submit_post_forms() {
        let template = PluginsTemplate {
            base: BaseTemplateData {
                is_auth: true,
                is_admin: true,
                translate: I18n::new().get_all_translations("en-US"),
                version: "0.0.0-test",
            },
            plugins: vec![PluginInfo {
                key: "public_roads".to_string(),
                source: String::new(),
                doc: Default::default(),
                enabled: true,
            }],
        };
        let html = template.render().unwrap();

        assert!(
            html.contains(r#"<form method="post" action="/admin/plugins/toggle/public_roads" data-toast="updated">"#)
        );
        assert!(
            html.contains(r#"<form id="modal-delete-form" method="post" data-toast="deleted">"#)
        );
    }
}
