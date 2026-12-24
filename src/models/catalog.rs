use crate::{
    auth::Group,
    config::{
        consts::{
            DEFAULT_POINT_CLUSTER_MIN_POINTS, DEFAULT_POINT_CLUSTER_RADIUS,
            DEFAULT_SIMPLIFY_TOLERANCE, DEFAULT_ZOOM_SIMPLIFY,
        },
        layers::{create_layer, delete_layer, get_layers, switch_layer_published, update_layer},
    },
    error::{AppError, AppResult},
    models::category::Category,
};
use html_escape::encode_safe;
use serde::{Deserialize, Serialize};

pub enum StateLayer {
    Any,
    Published,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Layer {
    pub id: String,
    pub category: Category,
    pub geometry: String,
    pub name: String,
    pub alias: String,
    pub description: String,
    pub database_id: String,
    pub schema: String,
    pub table_name: String,
    pub fields: Vec<String>,
    pub filter: Option<String>,
    pub srid: Option<u32>,
    pub geom: Option<String>,
    /// label_layer: when true, tiles for this layer also carry a `{name}_labels`
    /// MVT layer with one point per feature (ST_PointOnSurface), so labels
    /// don't repeat across the tiles a polygon/line spans.
    pub label_layer: bool,
    pub sql_mode: Option<String>,
    pub buffer: Option<u32>,
    pub extent: Option<u32>,
    pub zmin: Option<u32>,
    pub zmax: Option<u32>,
    /// zoom_full_detail: zoom level at/above which `buffer_do_not_simplify`
    /// and `extent_do_not_simplify` are used instead of `buffer`/`extent`.
    /// Exists to keep the "identify" click tool precise on irregular
    /// parcels at high zoom: a looser buffer/extent (fine for overview
    /// rendering at low zoom) can bleed a neighboring parcel's geometry
    /// into the clicked tile or round its boundary, causing the wrong
    /// feature to be picked.
    pub zoom_full_detail: Option<u32>,
    /// zoom_simplify: when `z < zoom_simplify`, the geometry fed into
    /// `ST_AsMVTGeom` is wrapped in `ST_SimplifyPreserveTopology` using
    /// `simplify_tolerance` (meters, applied after `ST_Transform(geom,
    /// 3857)`). `0` or unset disables this.
    pub zoom_simplify: Option<u32>,
    pub simplify_tolerance: Option<f64>,
    /// point_clustering: when true and `geometry == "points"`, points are
    /// aggregated into grid-cell clusters wherever a cell is dense enough;
    /// density per cell decides at every zoom, optionally capped by
    /// `point_cluster_max_zoom`. Defaults to false when absent so a catalog
    /// snapshot serialized by an older instance still deserializes during a
    /// rolling upgrade.
    #[serde(default)]
    pub point_clustering: bool,
    /// point_cluster_radius: cluster cell size in screen pixels (default 50).
    pub point_cluster_radius: Option<u32>,
    /// point_cluster_min_points: minimum points for a cell to become a
    /// cluster (default 2; values below 2 are treated as 2).
    pub point_cluster_min_points: Option<u32>,
    /// point_cluster_max_zoom: clustering applies only below this zoom;
    /// unset means no cap.
    pub point_cluster_max_zoom: Option<u32>,
    pub buffer_do_not_simplify: Option<u32>,
    pub extent_do_not_simplify: Option<u32>,
    pub clip_geom: Option<bool>,
    pub delete_cache_on_start: Option<bool>,
    /// max_cache_age: on seconds: default 0 -> infinite
    pub max_cache_age: Option<u64>,
    pub max_records: Option<u64>,
    pub published: bool,
    #[serde(rename = "source")]
    pub url: Option<String>,
    pub groups: Option<Vec<Group>>,
}

impl Layer {
    pub fn get_geom(&self) -> String {
        self.geom.as_deref().unwrap_or("geom").to_string()
    }

    pub fn get_sql_mode(&self) -> String {
        self.sql_mode.as_deref().unwrap_or("CTE").to_string()
    }

    pub fn get_filter(&self) -> String {
        self.filter.as_deref().unwrap_or("").to_string()
    }

    pub fn get_srid(&self) -> u32 {
        self.srid.unwrap_or(4326)
    }

    pub fn get_buffer(&self) -> u32 {
        self.buffer.unwrap_or(256)
    }

    pub fn get_extent(&self) -> u32 {
        self.extent.unwrap_or(4096)
    }

    pub fn get_zmin(&self) -> u32 {
        self.zmin.unwrap_or(0)
    }

    pub fn get_zmax(&self) -> u32 {
        self.zmax.unwrap_or(22)
    }

    pub fn get_zoom_full_detail(&self) -> u32 {
        self.zoom_full_detail.unwrap_or(16)
    }

    pub fn get_zoom_simplify(&self) -> u32 {
        self.zoom_simplify.unwrap_or(DEFAULT_ZOOM_SIMPLIFY)
    }

    pub fn get_simplify_tolerance(&self) -> f64 {
        self.simplify_tolerance
            .unwrap_or(DEFAULT_SIMPLIFY_TOLERANCE)
    }

    pub fn get_point_cluster_radius(&self) -> u32 {
        self.point_cluster_radius
            .unwrap_or(DEFAULT_POINT_CLUSTER_RADIUS)
    }

    pub fn get_point_cluster_min_points(&self) -> u32 {
        self.point_cluster_min_points
            .unwrap_or(DEFAULT_POINT_CLUSTER_MIN_POINTS)
            .max(2)
    }

    pub fn get_buffer_do_not_simplify(&self) -> u32 {
        self.buffer_do_not_simplify.unwrap_or(256)
    }

    pub fn get_extent_do_not_simplify(&self) -> u32 {
        self.extent_do_not_simplify.unwrap_or(4096)
    }

    pub fn get_clip_geom(&self) -> bool {
        self.clip_geom.unwrap_or(true)
    }

    pub fn get_delete_cache_on_start(&self) -> bool {
        self.delete_cache_on_start.unwrap_or(false)
    }

    pub fn get_max_cache_age(&self) -> u64 {
        self.max_cache_age.unwrap_or(0)
    }

    pub fn get_max_records(&self) -> u64 {
        self.max_records.unwrap_or(0)
    }

    pub fn database_id_capitalized(&self) -> String {
        let mut c = self.database_id.chars();
        match c.next() {
            None => String::new(),
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        }
    }

    pub fn info_html(&self) -> String {
        fn row(label: &str, value: &str) -> String {
            format!(
                r#"<div class="cfg-row"><dt class="cfg-label">{label}</dt><dd class="cfg-value">{value}</dd></div>"#
            )
        }
        fn badge(value: &str) -> String {
            let (cls, icon) = match value {
                "true" => ("cfg-badge-ok", "✓"),
                "false" => ("cfg-badge-off", "✗"),
                _ => ("cfg-badge-neutral", ""),
            };
            format!(r#"<span class="{cls}">{icon} {value}</span>"#)
        }

        let mut rows = String::new();
        rows += &row("ID", &self.id.to_string());
        rows += &row(
            "Source",
            &format!(
                r#"<span class="server"></span>/services/tiles/{}:{}/{{z}}/{{x}}/{{y}}.pbf"#,
                encode_safe(&self.category.name),
                encode_safe(&self.name)
            ),
        );
        rows += &row(
            "Style reference",
            &format!(
                "mvt://services/tiles/{}:{}/{{z}}/{{x}}/{{y}}.pbf",
                encode_safe(&self.category.name),
                encode_safe(&self.name)
            ),
        );
        rows += &row("Name", &encode_safe(&self.name));
        rows += &row("Alias", &encode_safe(&self.alias));
        rows += &row("Database", &encode_safe(&self.database_id));
        rows += &row("Description", &encode_safe(&self.description));
        rows += &row("Schema", &encode_safe(&self.schema));
        rows += &row("Table", &encode_safe(&self.table_name));
        rows += &row("Fields", &encode_safe(&self.fields.join(", ")));
        rows += &row("Geom field", &encode_safe(&self.get_geom()));
        rows += &row("Label layer", &badge(&self.label_layer.to_string()));
        rows += &row("SQL Mode", &encode_safe(&self.get_sql_mode()));
        rows += &row("SRID", &self.get_srid().to_string());
        rows += &row("Filter", &encode_safe(&self.get_filter()));
        rows += &row("Buffer", &self.get_buffer().to_string());
        rows += &row("Extent", &self.get_extent().to_string());
        rows += &row("Zoom min", &self.get_zmin().to_string());
        rows += &row("Zoom max", &self.get_zmax().to_string());
        rows += &row(
            "Full detail from zoom",
            &self.get_zoom_full_detail().to_string(),
        );
        rows += &row("Simplify below zoom", &self.get_zoom_simplify().to_string());
        rows += &row(
            "Simplify tolerance (m)",
            &self.get_simplify_tolerance().to_string(),
        );
        rows += &row(
            "Point clustering",
            &badge(&self.point_clustering.to_string()),
        );
        rows += &row(
            "Cluster radius (px)",
            &self.get_point_cluster_radius().to_string(),
        );
        rows += &row(
            "Cluster min points",
            &self.get_point_cluster_min_points().to_string(),
        );
        rows += &row(
            "Cluster max zoom",
            &self
                .point_cluster_max_zoom
                .map_or_else(|| "-".to_string(), |z| z.to_string()),
        );
        rows += &row(
            "Buffer no-simplify",
            &self.get_buffer_do_not_simplify().to_string(),
        );
        rows += &row(
            "Extent no-simplify",
            &self.get_extent_do_not_simplify().to_string(),
        );
        rows += &row("Clip geom", &badge(&self.get_clip_geom().to_string()));
        rows += &row(
            "Delete cache on start",
            &badge(&self.get_delete_cache_on_start().to_string()),
        );
        rows += &row("Max cache age (s)", &self.get_max_cache_age().to_string());
        rows += &row("Max records", &self.get_max_records().to_string());
        rows += &row("Published", &badge(&self.published.to_string()));
        rows += &row("Allowed groups", &encode_safe(&self.groups_as_string()));

        format!(r#"<dl class="cfg-table">{rows}</dl>"#)
    }

    pub fn groups_as_string(&self) -> String {
        self.groups
            .as_ref()
            .map(|groups| {
                groups
                    .iter()
                    .map(|group| group.name.clone())
                    .collect::<Vec<String>>()
                    .join(" | ")
            })
            .unwrap_or_default()
    }

    pub fn groups_as_vec_string(&self) -> Vec<String> {
        self.groups
            .as_ref()
            .map(|groups| {
                groups
                    .iter()
                    .map(|group| group.name.clone())
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default()
    }

    pub fn has_group_id(&self, id: &str) -> bool {
        self.groups
            .as_ref()
            .is_some_and(|groups| groups.iter().any(|group| group.id == id))
    }

    pub fn is_admin(&self) -> bool {
        self.groups_as_vec_string().contains(&"admin".to_string())
    }

    pub fn sort_by_category_and_name(layers: &mut [Layer]) {
        layers.sort_by(|a, b| {
            a.category
                .name
                .to_lowercase()
                .cmp(&b.category.name.to_lowercase())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Catalog {
    pub layers: Vec<Layer>,
}

impl Catalog {
    pub async fn new(pool: &sqlx::SqlitePool) -> AppResult<Self> {
        let layers = get_layers(Some(pool)).await?;
        // layers.sort_by(|a, b| {
        //     a.category
        //         .name
        //         .to_lowercase()
        //         .cmp(&b.category.name.to_lowercase())
        //         .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        // });

        Ok(Self { layers })
    }

    pub fn find_layer_by_name<'a>(
        &'a self,
        target_name: &'a str,
        state: StateLayer,
    ) -> Option<&'a Layer> {
        match state {
            StateLayer::Any => self.layers.iter().find(|layer| layer.name == target_name),
            StateLayer::Published => self
                .layers
                .iter()
                .find(|layer| layer.name == target_name && layer.published),
        }
    }

    pub fn find_layer_by_category_and_name<'a>(
        &'a self,
        target_category: &'a str,
        target_name: &'a str,
        state: StateLayer,
    ) -> Option<&'a Layer> {
        match state {
            StateLayer::Any => self
                .layers
                .iter()
                .find(|layer| layer.category.name == target_category && layer.name == target_name),
            StateLayer::Published => self.layers.iter().find(|layer| {
                layer.category.name == target_category
                    && layer.name == target_name
                    && layer.published
            }),
        }
    }

    pub fn find_layers_by_category<'a>(
        &'a self,
        target_category: &'a str,
        state: StateLayer,
    ) -> Vec<&'a Layer> {
        self.layers
            .iter()
            .filter(|layer| match state {
                StateLayer::Any => layer.category.name == target_category,
                StateLayer::Published => layer.category.name == target_category && layer.published,
            })
            .collect()
    }

    pub fn find_layer_position_by_name(
        &self,
        target_name: &str,
        state: StateLayer,
    ) -> Option<usize> {
        match state {
            StateLayer::Any => self
                .layers
                .iter()
                .position(|layer| layer.name == target_name),
            StateLayer::Published => self
                .layers
                .iter()
                .position(|layer| layer.name == target_name && layer.published),
        }
    }

    pub fn find_layer_by_id<'a>(
        &'a self,
        target_id: &'a str,
        state: StateLayer,
    ) -> Option<&'a Layer> {
        match state {
            StateLayer::Any => self.layers.iter().find(|layer| layer.id == target_id),
            StateLayer::Published => self
                .layers
                .iter()
                .find(|layer| layer.id == target_id && layer.published),
        }
    }

    pub async fn swich_layer_published(&mut self, target_id: &str) -> AppResult<()> {
        switch_layer_published(None, target_id).await?;
        let position = self.layers.iter().position(|layer| layer.id == target_id);
        match position {
            Some(index) => self.layers[index].published = !self.layers.clone()[index].published,
            None => println!("layer not found"),
        }
        Ok(())
    }

    pub async fn add_layer(&mut self, mut layer: Layer) -> AppResult<()> {
        layer.name = crate::services::utils::normalize_name(&layer.name)?;
        crate::services::utils::validate_label_layer(&layer)?;
        create_layer(None, layer.clone()).await?;
        self.layers.push(layer);
        Ok(())
    }

    pub async fn update_layer(&mut self, mut layer: Layer) -> AppResult<()> {
        layer.name = crate::services::utils::normalize_name(&layer.name)?;
        crate::services::utils::validate_label_layer(&layer)?;
        let index = self
            .layers
            .iter()
            .position(|lyr| lyr.id == layer.id)
            .ok_or_else(|| AppError::NotFound(format!("Layer {} not found", layer.id)))?;
        update_layer(None, layer.clone()).await?;
        self.layers[index] = layer;

        Ok(())
    }

    pub async fn delete_layer(&mut self, id: String) -> AppResult<()> {
        delete_layer(None, id.as_str()).await?;
        self.layers.retain(|lyr| lyr.id != id);
        Ok(())
    }

    pub fn get_published_layers(&self) -> Vec<Layer> {
        self.layers
            .iter()
            .filter(|layer| layer.published)
            .cloned()
            .collect()
    }

    pub fn remove_layer_by_name(&mut self, target_name: &str) {
        self.layers.retain(|layer| layer.name != target_name);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn test_layer() -> Layer {
        Layer {
            id: "layer-1".to_string(),
            category: Category {
                id: "cat-1".to_string(),
                name: "public".to_string(),
                description: "".to_string(),
            },
            geometry: "polygons".to_string(),
            name: "parcels".to_string(),
            alias: "Parcels".to_string(),
            description: "Cadastral parcels".to_string(),
            database_id: "default".to_string(),
            schema: "public".to_string(),
            table_name: "parcels".to_string(),
            fields: vec!["gid".to_string()],
            filter: None,
            srid: None,
            geom: None,
            label_layer: false,
            sql_mode: None,
            buffer: None,
            extent: None,
            zmin: None,
            zmax: None,
            zoom_full_detail: None,
            zoom_simplify: None,
            simplify_tolerance: None,
            point_clustering: false,
            point_cluster_radius: None,
            point_cluster_min_points: None,
            point_cluster_max_zoom: None,
            buffer_do_not_simplify: None,
            extent_do_not_simplify: None,
            clip_geom: None,
            delete_cache_on_start: None,
            max_cache_age: None,
            max_records: None,
            published: true,
            url: None,
            groups: None,
        }
    }

    #[test]
    fn info_html_includes_mvt_style_reference_token() {
        let html = test_layer().info_html();
        assert!(
            html.contains("mvt://services/tiles/public:parcels/{z}/{x}/{y}.pbf"),
            "expected the mvt:// style-reference token in {html}"
        );
    }

    #[test]
    fn simplify_getters_default_when_unset() {
        let layer = test_layer();
        assert_eq!(layer.get_zoom_simplify(), 0);
        assert_eq!(layer.get_simplify_tolerance(), 10.0);
    }

    #[test]
    fn point_cluster_min_points_floors_at_two() {
        let mut layer = test_layer();
        for v in [Some(0), Some(1), None] {
            layer.point_cluster_min_points = v;
            assert_eq!(layer.get_point_cluster_min_points(), 2);
        }
        layer.point_cluster_min_points = Some(7);
        assert_eq!(layer.get_point_cluster_min_points(), 7);
    }
}
