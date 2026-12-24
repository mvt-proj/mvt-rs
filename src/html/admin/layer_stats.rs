//! Layer performance pages: what `monitor::layer_stats` recorded, and hints
//! drawn from each layer's configuration.

use std::time::Duration;

use askama::Template;
use salvo::prelude::*;
use time::format_description::well_known::Rfc3339;

use crate::{
    db::metadata::{GeometryIndexStatus, query_spatial_index_status},
    error::{AppError, AppResult},
    get_catalog,
    html::utils::{BaseTemplateData, make_base},
    models::catalog::{Layer, StateLayer},
    monitor::layer_stats::{LayerStats, ZoomSummary, layer_stats},
    services::tiles::cluster_grid::clustering_active,
};

/// The page answers without the index hint if the database takes longer.
const INDEX_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Below this zoom the map shows a region rather than a city, so hiding the
/// layer there may be an option.
const FAR_ZOOM: u32 = 12;

struct LayerRow {
    id: String,
    name: String,
    worst: ZoomSummary,
    /// Set when the layer was reset on its own, after the general start.
    own_since: Option<String>,
}

#[derive(Template)]
#[template(path = "admin/monitor/layers.html")]
struct LayerListTemplate {
    base: BaseTemplateData,
    since: String,
    rows: Vec<LayerRow>,
}

#[derive(Template)]
#[template(path = "admin/monitor/layer.html")]
struct LayerDetailTemplate {
    base: BaseTemplateData,
    since: String,
    layer: Layer,
    zooms: Vec<ZoomSummary>,
    hints: Vec<Hint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hint {
    CreateIndex,
    MinZoom,
    Simplify,
    Cluster,
}

impl Hint {
    fn text_key(&self) -> &'static str {
        match self {
            Hint::CreateIndex => "layer-stats-hint-index",
            Hint::MinZoom => "layer-stats-hint-min-zoom",
            Hint::Simplify => "layer-stats-hint-simplify",
            Hint::Cluster => "layer-stats-hint-cluster",
        }
    }
}

/// What to change in the layer to improve its flagged zooms.
fn hints(layer: &Layer, zooms: &[ZoomSummary], missing_index: bool) -> Vec<Hint> {
    let mut hints = Vec::new();
    if !zooms.iter().any(ZoomSummary::is_flagged) {
        return hints;
    }
    if missing_index {
        hints.push(Hint::CreateIndex);
    }
    if layer.get_zmin() == 0 && zooms.iter().any(|z| z.is_flagged() && z.zoom < FAR_ZOOM) {
        hints.push(Hint::MinZoom);
    }
    let is_points = layer.geometry == "points";
    let mut big = zooms.iter().filter(|z| z.is_too_big()).map(|z| z.zoom);
    if is_points {
        if big.any(|z| !clustering_active(layer, z)) {
            hints.push(Hint::Cluster);
        }
    } else if big.any(|z| z >= layer.get_zoom_simplify()) {
        hints.push(Hint::Simplify);
    }
    hints
}

/// Layers deleted since their tiles were recorded are left out.
fn rows(stats: &LayerStats, layers: &[Layer]) -> Vec<LayerRow> {
    stats
        .worst()
        .into_iter()
        .filter_map(|(id, worst)| {
            let layer = layers.iter().find(|layer| layer.id == id)?;
            Some(LayerRow {
                name: format!("{}:{}", layer.category.name, layer.name),
                own_since: (stats.since(Some(&id)) > stats.since(None))
                    .then(|| since(stats, Some(&id))),
                id,
                worst,
            })
        })
        .collect()
}

fn since(stats: &LayerStats, layer_id: Option<&str>) -> String {
    stats
        .since(layer_id)
        .replace_nanosecond(0)
        .ok()
        .and_then(|since| since.format(&Rfc3339).ok())
        .unwrap_or_default()
}

async fn is_index_missing(layer: &Layer) -> bool {
    let check = query_spatial_index_status(
        &layer.database_id,
        layer.schema.clone(),
        layer.table_name.clone(),
        layer.get_geom(),
    );
    matches!(
        tokio::time::timeout(INDEX_CHECK_TIMEOUT, check).await,
        Ok(Ok(GeometryIndexStatus::Missing))
    )
}

async fn requested_layer(req: &Request) -> AppResult<Layer> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    get_catalog()
        .await
        .read()
        .await
        .find_layer_by_id(&id, StateLayer::Any)
        .cloned()
        .ok_or(AppError::NotFound(format!("Layer {id} not found")))
}

#[handler]
pub async fn list(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let stats = layer_stats();
    let template = LayerListTemplate {
        base,
        since: since(stats, None),
        rows: rows(stats, &get_catalog().await.read().await.layers),
    };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn detail(req: &mut Request, res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let layer = requested_layer(req).await?;
    let (base, _) = make_base(depot).await;
    let stats = layer_stats();
    let zooms = stats.zooms(&layer.id);
    let missing_index = zooms.iter().any(ZoomSummary::is_flagged) && is_index_missing(&layer).await;
    let template = LayerDetailTemplate {
        base,
        since: since(stats, Some(&layer.id)),
        hints: hints(&layer, &zooms, missing_index),
        layer,
        zooms,
    };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn reset_all(res: &mut Response) {
    layer_stats().reset(None);
    res.render(Redirect::other("/admin/monitor/layers"));
}

#[handler]
pub async fn reset_layer(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let layer = requested_layer(req).await?;
    layer_stats().reset(Some(&layer.id));
    res.render(Redirect::other(format!(
        "/admin/monitor/layers/{}",
        layer.id
    )));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{i18n::I18n, models::catalog::tests::test_layer};
    use std::time::Duration;

    const LANGS: [&str; 6] = ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"];

    fn base(lang: &str) -> BaseTemplateData {
        BaseTemplateData {
            is_auth: true,
            is_admin: true,
            translate: I18n::new().get_all_translations(lang),
            version: "0.0.0-test",
        }
    }

    fn zoom(z: u32, millis: u64, bytes: usize) -> ZoomSummary {
        let stats = LayerStats::new();
        stats.record_tile("x", z, Duration::from_millis(millis), bytes);
        stats.zooms("x").remove(0)
    }

    #[test]
    fn a_layer_within_the_limits_gets_no_hints() {
        assert!(hints(&test_layer(), &[zoom(5, 10, 10)], true).is_empty());
    }

    #[test]
    fn a_missing_index_is_hinted_for_a_flagged_layer() {
        let slow = [zoom(5, 3000, 10)];
        assert!(hints(&test_layer(), &slow, true).contains(&Hint::CreateIndex));
        assert!(!hints(&test_layer(), &slow, false).contains(&Hint::CreateIndex));
    }

    #[test]
    fn minimum_zoom_is_hinted_while_the_layer_has_none() {
        let slow = [zoom(5, 3000, 10)];
        let mut layer = test_layer();
        for none in [None, Some(0)] {
            layer.zmin = none;
            assert!(hints(&layer, &slow, false).contains(&Hint::MinZoom));
        }
        // It can't help a layer that is only heavy when the map is close.
        assert!(!hints(&layer, &[zoom(16, 3000, 10)], false).contains(&Hint::MinZoom));
        assert!(
            !hints(&layer, &[zoom(5, 10, 10), zoom(16, 3000, 10)], false).contains(&Hint::MinZoom)
        );
        layer.zmin = Some(4);
        assert!(!hints(&layer, &slow, false).contains(&Hint::MinZoom));
    }

    #[test]
    fn simplifying_is_hinted_where_big_tiles_are_not_simplified() {
        let big = [zoom(8, 10, 600_000)];
        let mut layer = test_layer();
        for (zoom_simplify, expected) in [(None, true), (Some(8), true), (Some(9), false)] {
            layer.zoom_simplify = zoom_simplify;
            assert_eq!(
                hints(&layer, &big, false).contains(&Hint::Simplify),
                expected,
                "{zoom_simplify:?}"
            );
        }
        layer.zoom_simplify = None;
        assert!(!hints(&layer, &[zoom(8, 3000, 10)], false).contains(&Hint::Simplify));
        layer.geometry = "points".to_string();
        assert!(!hints(&layer, &big, false).contains(&Hint::Simplify));
    }

    #[test]
    fn clustering_is_hinted_where_big_point_tiles_are_not_clustered() {
        let big = [zoom(8, 10, 600_000)];
        let mut layer = test_layer();
        assert!(!hints(&layer, &big, false).contains(&Hint::Cluster));
        layer.geometry = "points".to_string();
        assert!(hints(&layer, &big, false).contains(&Hint::Cluster));
        layer.point_clustering = true;
        assert!(!hints(&layer, &big, false).contains(&Hint::Cluster));
        layer.point_cluster_max_zoom = Some(8);
        assert!(hints(&layer, &big, false).contains(&Hint::Cluster));
    }

    #[test]
    fn rows_keep_the_order_and_skip_deleted_layers() {
        let mut renamed = test_layer();
        renamed.name = "renamed".to_string();
        let stats = LayerStats::new();
        stats.record_tile("gone", 1, Duration::from_millis(10), 10);
        stats.record_tile(&renamed.id, 2, Duration::from_millis(10), 10);
        let rows = rows(&stats, &[renamed]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "public:renamed");
    }

    #[test]
    fn a_layer_reset_on_its_own_shows_its_own_start() {
        let stats = LayerStats::new();
        let record = || stats.record_tile("layer-1", 2, Duration::from_millis(10), 10);
        record();
        assert_eq!(rows(&stats, &[test_layer()])[0].own_since, None);

        stats.reset(Some("layer-1"));
        record();
        let rows = rows(&stats, &[test_layer()]);
        assert_eq!(rows[0].own_since, Some(since(&stats, Some("layer-1"))));

        let html = LayerListTemplate {
            base: base("en-US"),
            since: "general".to_string(),
            rows,
        }
        .render()
        .unwrap();
        assert_eq!(html.matches("data-local-time>").count(), 2);
    }

    #[test]
    fn list_page_renders_rows_and_the_empty_state_in_every_language() {
        let mut layer = test_layer();
        layer.name = "<b>x".to_string();
        for lang in LANGS {
            let page = |rows| {
                LayerListTemplate {
                    base: base(lang),
                    since: "2026-12-24T09:10:00Z".to_string(),
                    rows,
                }
                .render()
                .unwrap()
            };
            let stats = LayerStats::new();
            stats.record_tile("layer-1", 8, Duration::from_millis(6100), 4_800_000);
            let html = page(rows(&stats, std::slice::from_ref(&layer)));
            assert!(html.contains(r#"href="/admin/monitor/layers/layer-1""#));
            assert!(html.contains("6100 ms") && html.contains("4800 KB"));
            assert!(html.contains("data-heavy"));
            assert!(!html.contains("<b>x"));
            assert!(!html.contains("data-empty"));

            let empty = page(vec![]);
            assert!(empty.contains("data-empty") && !empty.contains("<table"));
        }
    }

    #[test]
    fn detail_page_shows_each_hint_in_every_language() {
        for lang in LANGS {
            let html = LayerDetailTemplate {
                base: base(lang),
                since: "2026-12-24T09:10:00Z".to_string(),
                layer: test_layer(),
                zooms: vec![zoom(3, 10, 10), zoom(8, 6100, 600_000)],
                hints: vec![
                    Hint::CreateIndex,
                    Hint::MinZoom,
                    Hint::Simplify,
                    Hint::Cluster,
                ],
            }
            .render()
            .unwrap();
            assert_eq!(html.matches("data-hint").count(), 4);
            assert_eq!(html.matches("data-heavy").count(), 1);
            assert!(html.contains(r#"href="/admin/catalog/layers/edit/layer-1""#));
            assert!(html.contains(r#"action="/admin/monitor/layers/layer-1/reset""#));
        }
    }

    #[test]
    fn every_text_is_translated() {
        for lang in LANGS {
            let texts = I18n::new().get_all_translations(lang);
            for hint in [
                Hint::CreateIndex,
                Hint::MinZoom,
                Hint::Simplify,
                Hint::Cluster,
            ] {
                assert!(texts.contains_key(hint.text_key()), "{lang}");
            }
        }
    }
}
