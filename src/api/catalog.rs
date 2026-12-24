use salvo::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    auth::Group,
    db::{
        filter_check::{FilterTarget, ensure_filter_can_be_saved},
        metadata::{
            estimate_distinct_count, is_distinct_allowed_udt, query_distinct_values, query_fields,
        },
    },
    error::{AppError, AppResult},
    get_auth, get_cache_wrapper, get_catalog,
    models::{
        catalog::{Layer, StateLayer},
        category::Category,
    },
};

#[handler]
pub async fn list(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let catalog = get_catalog().await.read().await;
    let mut layers = catalog.layers.clone();
    let scheme = req.scheme().to_string();

    let host = req
        .headers()
        .get("host")
        .ok_or(AppError::RequestParamError(
            "Missing host header".to_string(),
        ))?
        .to_str()
        .map_err(|_| AppError::RequestParamError("Invalid host header encoding".to_string()))?;

    for layer in &mut layers {
        layer.url = Some(format!(
            "{scheme}://{host}/services/tiles/{}:{}/{{z}}/{{x}}/{{y}}.pbf",
            layer.category.name, layer.name
        ));
    }

    res.render(Json(&layers));
    Ok(())
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
struct NewLayerRequest {
    category: String,
    database_id: String,
    geometry: String,
    name: String,
    alias: String,
    description: String,
    schema: String,
    table: String,
    fields: Vec<String>,
    filter: Option<String>,
    srid: Option<u32>,
    geom: Option<String>,
    label_layer: Option<bool>,
    sql_mode: Option<String>,
    buffer: Option<u32>,
    extent: Option<u32>,
    zmin: Option<u32>,
    zmax: Option<u32>,
    zoom_full_detail: Option<u32>,
    zoom_simplify: Option<u32>,
    simplify_tolerance: Option<f64>,
    #[serde(default)]
    point_clustering: bool,
    point_cluster_radius: Option<u32>,
    point_cluster_min_points: Option<u32>,
    point_cluster_max_zoom: Option<u32>,
    buffer_do_not_simplify: Option<u32>,
    extent_do_not_simplify: Option<u32>,
    clip_geom: Option<bool>,
    delete_cache_on_start: Option<bool>,
    max_cache_age: Option<u64>,
    max_records: Option<u64>,
    published: bool,
    groups: Option<Vec<String>>,
}

#[handler]
pub async fn create_layer(res: &mut Response, layer_form: NewLayerRequest) -> AppResult<()> {
    ensure_filter_can_be_saved(
        &FilterTarget {
            database_id: &layer_form.database_id,
            schema: &layer_form.schema,
            table: &layer_form.table,
            filter: layer_form.filter.as_deref().unwrap_or_default(),
        },
        res,
    )
    .await?;

    let category = Category::from_id(&layer_form.category).await?;

    let auth = get_auth().await.read().await;
    let groups: Vec<Group> = layer_form
        .groups
        .as_ref()
        .map(|names| auth.resolve_groups_by_name(names))
        .unwrap_or_default();
    drop(auth);

    let name = crate::services::utils::normalize_name(&layer_form.name)?;

    let layer = Layer {
        id: uuid::Uuid::new_v4().simple().to_string(),
        category,
        database_id: layer_form.database_id,
        geometry: layer_form.geometry,
        name,
        alias: layer_form.alias,
        description: layer_form.description,
        schema: layer_form.schema,
        table_name: layer_form.table,
        fields: layer_form.fields,
        filter: layer_form.filter,
        srid: layer_form.srid,
        geom: layer_form.geom,
        label_layer: layer_form.label_layer.unwrap_or(false),
        sql_mode: layer_form.sql_mode,
        buffer: layer_form.buffer,
        extent: layer_form.extent,
        zmin: layer_form.zmin,
        zmax: layer_form.zmax,
        zoom_full_detail: layer_form.zoom_full_detail,
        zoom_simplify: layer_form.zoom_simplify,
        simplify_tolerance: layer_form.simplify_tolerance,
        point_clustering: layer_form.point_clustering,
        point_cluster_radius: layer_form.point_cluster_radius,
        point_cluster_min_points: layer_form.point_cluster_min_points,
        point_cluster_max_zoom: layer_form.point_cluster_max_zoom,
        buffer_do_not_simplify: layer_form.buffer_do_not_simplify,
        extent_do_not_simplify: layer_form.extent_do_not_simplify,
        clip_geom: layer_form.clip_geom,
        delete_cache_on_start: layer_form.delete_cache_on_start,
        max_cache_age: layer_form.max_cache_age,
        max_records: layer_form.max_records,
        published: layer_form.published,
        url: None,
        groups: Some(groups),
    };

    let mut catalog = get_catalog().await.write().await;
    catalog.add_layer(layer.clone()).await?;
    res.render(Json(&layer));
    Ok(())
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
struct UpdateLayerRequest {
    #[salvo(extract(source(from = "param")))]
    id: String,
    category: String,
    database_id: String,
    geometry: String,
    name: String,
    alias: String,
    description: String,
    schema: String,
    table: String,
    fields: Vec<String>,
    filter: Option<String>,
    srid: Option<u32>,
    geom: Option<String>,
    label_layer: Option<bool>,
    sql_mode: Option<String>,
    buffer: Option<u32>,
    extent: Option<u32>,
    zmin: Option<u32>,
    zmax: Option<u32>,
    zoom_full_detail: Option<u32>,
    zoom_simplify: Option<u32>,
    simplify_tolerance: Option<f64>,
    #[serde(default)]
    point_clustering: bool,
    point_cluster_radius: Option<u32>,
    point_cluster_min_points: Option<u32>,
    point_cluster_max_zoom: Option<u32>,
    buffer_do_not_simplify: Option<u32>,
    extent_do_not_simplify: Option<u32>,
    clip_geom: Option<bool>,
    delete_cache_on_start: Option<bool>,
    max_cache_age: Option<u64>,
    max_records: Option<u64>,
    published: bool,
    groups: Option<Vec<String>>,
}

/// Full-replace update (PUT semantics): every field of the stored layer is
/// overwritten by the request. Omitted optional fields become `None`/default,
/// they are not preserved, so clients must send the whole layer.
#[handler]
pub async fn update_layer(res: &mut Response, layer_form: UpdateLayerRequest) -> AppResult<()> {
    ensure_filter_can_be_saved(
        &FilterTarget {
            database_id: &layer_form.database_id,
            schema: &layer_form.schema,
            table: &layer_form.table,
            filter: layer_form.filter.as_deref().unwrap_or_default(),
        },
        res,
    )
    .await?;

    let category = Category::from_id(&layer_form.category).await?;

    let auth = get_auth().await.read().await;
    let groups: Vec<Group> = layer_form
        .groups
        .as_ref()
        .map(|names| auth.resolve_groups_by_name(names))
        .unwrap_or_default();
    drop(auth);

    let name = crate::services::utils::normalize_name(&layer_form.name)?;
    let layer_key = format!("{}_{}", category.name, name);

    let mut catalog = get_catalog().await.write().await;
    if catalog
        .find_layer_by_id(&layer_form.id, StateLayer::Any)
        .is_none()
    {
        return Err(AppError::NotFound(format!(
            "Layer {} not found",
            layer_form.id
        )));
    }

    let layer = Layer {
        id: layer_form.id,
        category,
        database_id: layer_form.database_id,
        geometry: layer_form.geometry,
        name,
        alias: layer_form.alias,
        description: layer_form.description,
        schema: layer_form.schema,
        table_name: layer_form.table,
        fields: layer_form.fields,
        filter: layer_form.filter,
        srid: layer_form.srid,
        geom: layer_form.geom,
        label_layer: layer_form.label_layer.unwrap_or(false),
        sql_mode: layer_form.sql_mode,
        buffer: layer_form.buffer,
        extent: layer_form.extent,
        zmin: layer_form.zmin,
        zmax: layer_form.zmax,
        zoom_full_detail: layer_form.zoom_full_detail,
        zoom_simplify: layer_form.zoom_simplify,
        simplify_tolerance: layer_form.simplify_tolerance,
        point_clustering: layer_form.point_clustering,
        point_cluster_radius: layer_form.point_cluster_radius,
        point_cluster_min_points: layer_form.point_cluster_min_points,
        point_cluster_max_zoom: layer_form.point_cluster_max_zoom,
        buffer_do_not_simplify: layer_form.buffer_do_not_simplify,
        extent_do_not_simplify: layer_form.extent_do_not_simplify,
        clip_geom: layer_form.clip_geom,
        delete_cache_on_start: layer_form.delete_cache_on_start,
        max_cache_age: layer_form.max_cache_age,
        max_records: layer_form.max_records,
        published: layer_form.published,
        url: None,
        groups: Some(groups),
    };

    catalog.update_layer(layer.clone()).await?;
    drop(catalog);

    crate::invalidate_layer_tile_cache(&layer_key).await?;

    res.render(Json(&layer));
    Ok(())
}

#[handler]
pub async fn delete_layer(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;

    let mut catalog = get_catalog().await.write().await;
    if catalog.find_layer_by_id(&id, StateLayer::Any).is_none() {
        return Err(AppError::NotFound(format!("Layer {id} not found")));
    }

    catalog.delete_layer(id).await?;
    res.render(Json(serde_json::json!({ "deleted": true })));
    Ok(())
}

#[handler]
pub async fn toggle_published(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;

    let mut catalog = get_catalog().await.write().await;
    if catalog.find_layer_by_id(&id, StateLayer::Any).is_none() {
        return Err(AppError::NotFound(format!("Layer {id} not found")));
    }

    catalog.swich_layer_published(&id).await?;

    let layer = catalog
        .find_layer_by_id(&id, StateLayer::Any)
        .ok_or_else(|| AppError::NotFound(format!("Layer {id} not found")))?;
    res.render(Json(layer));
    Ok(())
}

#[handler]
pub async fn delete_layer_cache(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;

    let layer_name = {
        let catalog = get_catalog().await.read().await;
        let layer = catalog
            .find_layer_by_id(&id, StateLayer::Any)
            .ok_or_else(|| AppError::NotFound(format!("Layer {id} not found")))?;
        format!("{}_{}", layer.category.name, layer.name)
    };

    get_cache_wrapper().delete_layer_cache(&layer_name).await?;
    res.render(Json(serde_json::json!({ "deleted": true })));
    Ok(())
}

/// Clamps a caller-requested `limit` into `[1, server_max]`, defaulting to
/// `server_max` when the caller didn't supply one. Floors `server_max`
/// itself to at least 1 internally, so this never panics (via
/// `Ord::clamp`'s `min <= max` requirement) regardless of what `server_max`
/// the caller passes in — callers don't need to remember to floor it first.
pub fn clamp_limit(requested: Option<u32>, server_max: u32) -> u32 {
    let server_max = server_max.max(1);
    requested.unwrap_or(server_max).clamp(1, server_max)
}

/// Whether the estimated distinct-value cardinality is so far beyond the
/// server's configured max that running the real query isn't worth it.
/// Always compares against `server_max` (the server-wide ceiling), never
/// against the caller's requested/clamped `limit` — a small `?limit=` must
/// not make this trip early.
pub fn cardinality_guard_exceeded(estimate: Option<i64>, server_max: u32) -> bool {
    estimate.is_some_and(|n| n > server_max as i64 * 3)
}

#[handler]
pub async fn distinct_values(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    let field = req
        .param::<String>("field")
        .ok_or(AppError::RequestParamError("field".to_string()))?;
    let requested_limit = req.query::<u32>("limit");

    let layer = {
        let catalog = get_catalog().await.read().await;
        catalog
            .find_layer_by_id(&id, StateLayer::Any)
            .ok_or_else(|| AppError::NotFound(format!("Layer {id} not found")))?
            .clone()
    };

    if !layer.fields.contains(&field) {
        return Err(AppError::InvalidInput(format!(
            "Field '{field}' is not part of layer '{}'. Available fields: {}",
            id,
            layer.fields.join(", ")
        )));
    }

    let fields = query_fields(
        &layer.database_id,
        layer.schema.clone(),
        layer.table_name.clone(),
    )
    .await?;
    let udt = fields
        .iter()
        .find(|f| f.name == field)
        .map(|f| f.udt.clone())
        .ok_or_else(|| {
            AppError::InvalidInput(format!(
                "Field '{field}' was not found on the underlying table for layer '{id}'"
            ))
        })?;

    if !is_distinct_allowed_udt(&udt) {
        return Err(AppError::InvalidInput(format!(
            "Field '{field}' has type '{udt}', which is not supported for distinct value queries"
        )));
    }

    let server_max = crate::get_max_distinct_values();

    let estimate =
        estimate_distinct_count(&layer.database_id, &layer.schema, &layer.table_name, &field)
            .await?;
    if cardinality_guard_exceeded(estimate, server_max) {
        let guard_threshold = server_max as i64 * 3;
        return Err(AppError::TooManyDistinctValues(format!(
            "Estimated {} distinct values exceeds {guard_threshold} (3x the configured max_distinct_values of {server_max})",
            estimate.unwrap_or_default()
        )));
    }

    let effective_limit = clamp_limit(requested_limit, server_max);

    let result = query_distinct_values(
        &layer.database_id,
        &layer.schema,
        &layer.table_name,
        &field,
        &udt,
        &layer.get_filter(),
        effective_limit,
    )
    .await?;

    res.render(Json(&result));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_limit_defaults_to_server_max_when_absent() {
        assert_eq!(clamp_limit(None, 100), 100);
    }

    #[test]
    fn clamp_limit_clamps_zero_up_to_one() {
        assert_eq!(clamp_limit(Some(0), 100), 1);
    }

    #[test]
    fn clamp_limit_clamps_above_server_max_down_to_it() {
        assert_eq!(clamp_limit(Some(9999), 100), 100);
    }

    #[test]
    fn clamp_limit_passes_through_a_reasonable_value() {
        assert_eq!(clamp_limit(Some(5), 100), 5);
    }

    #[test]
    fn cardinality_guard_uses_server_max_not_a_small_requested_limit() {
        // 16 distinct values must NOT trip the guard even though the caller
        // only asked for ?limit=5 — the guard keys off server_max (100), not
        // the caller's limit. This is the bug the brainstorming review caught.
        assert!(!cardinality_guard_exceeded(Some(16), 100));
    }

    #[test]
    fn cardinality_guard_trips_well_beyond_server_max() {
        assert!(cardinality_guard_exceeded(Some(100_000), 100));
    }

    #[test]
    fn cardinality_guard_does_not_trip_when_no_estimate_available() {
        assert!(!cardinality_guard_exceeded(None, 100));
    }

    fn base_payload(extra: &str) -> String {
        format!(
            r#"{{"category":"c","database_id":"d","geometry":"points","name":"n","alias":"","description":"","schema":"public","table":"t","fields":["a"],"published":true{extra}}}"#
        )
    }

    #[test]
    fn new_layer_request_defaults_point_clustering_off() {
        let req: NewLayerRequest = serde_json::from_str(&base_payload("")).unwrap();
        assert!(!req.point_clustering);
        assert_eq!(req.point_cluster_radius, None);
        assert_eq!(req.point_cluster_min_points, None);
        assert_eq!(req.point_cluster_max_zoom, None);
    }

    #[test]
    fn new_layer_request_reads_point_clustering_values() {
        let extra = r#","point_clustering":true,"point_cluster_radius":40,"point_cluster_min_points":3,"point_cluster_max_zoom":12"#;
        let req: NewLayerRequest = serde_json::from_str(&base_payload(extra)).unwrap();
        assert!(req.point_clustering);
        assert_eq!(req.point_cluster_radius, Some(40));
        assert_eq!(req.point_cluster_min_points, Some(3));
        assert_eq!(req.point_cluster_max_zoom, Some(12));
    }

    #[test]
    fn update_layer_request_reads_point_clustering_values() {
        let extra = r#","id":"x","point_clustering":true,"point_cluster_radius":40"#;
        let req: UpdateLayerRequest = serde_json::from_str(&base_payload(extra)).unwrap();
        assert!(req.point_clustering);
        assert_eq!(req.point_cluster_radius, Some(40));
        assert_eq!(req.point_cluster_max_zoom, None);
    }
}
