use askama::Template;
use salvo::prelude::*;

use crate::{
    error::AppResult,
    get_catalog, get_db_registry,
    html::utils::{BaseTemplateData, make_base},
    services::layer_health::{LayerHealth, check_layers},
};

#[derive(Template)]
#[template(path = "admin/health/layers.html")]
struct LayersHealthTemplate {
    base: BaseTemplateData,
    health: LayerHealth,
}

/// "Needs review" fragment that the home page loads for administrators.
#[handler]
pub async fn layers(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    // Cloned so the catalog lock isn't held while the databases answer.
    let layers = get_catalog().await.read().await.layers.clone();
    let health = check_layers(&layers, get_db_registry()).await;

    let template = LayersHealthTemplate { base, health };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{i18n::I18n, services::layer_health::LayerRef};

    fn layer(name: &str) -> LayerRef {
        LayerRef {
            id: "layer-1".to_string(),
            category: "public".to_string(),
            name: name.to_string(),
            location: "public.parcels.geom".to_string(),
        }
    }

    fn render(lang: &str, health: LayerHealth) -> String {
        LayersHealthTemplate {
            base: BaseTemplateData {
                is_auth: true,
                is_admin: true,
                translate: I18n::new().get_all_translations(lang),
                version: "0.0.0-test",
            },
            health,
        }
        .render()
        .unwrap()
    }

    #[test]
    fn fragment_links_missing_index_layers_to_their_form() {
        let html = render(
            "en-US",
            LayerHealth {
                missing_index: vec![layer("parcels")],
                ..Default::default()
            },
        );
        assert!(html.contains("/admin/catalog/layers/edit/layer-1"));
        assert!(html.contains("public.parcels.geom"));
    }

    #[test]
    fn fragment_escapes_layer_names() {
        let html = render(
            "en-US",
            LayerHealth {
                missing_index: vec![layer("<script>x</script>")],
                not_found: vec![layer("<script>x</script>")],
                ..Default::default()
            },
        );
        assert!(html.contains("script"));
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn fragment_reports_healthy_state() {
        let ok = "No problems found in the layers.";
        assert!(render("en-US", LayerHealth::default()).contains(ok));

        let failed = render(
            "en-US",
            LayerHealth {
                failed_databases: vec!["works".to_string()],
                ..Default::default()
            },
        );
        assert!(!failed.contains(ok));
        assert!(failed.contains("works"));
    }

    #[test]
    fn fragment_renders_in_every_locale() {
        for lang in ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"] {
            render(
                lang,
                LayerHealth {
                    missing_index: vec![layer("a")],
                    not_found: vec![layer("b")],
                    unverifiable: 2,
                    failed_databases: vec!["works".to_string()],
                },
            );
        }
    }
}
