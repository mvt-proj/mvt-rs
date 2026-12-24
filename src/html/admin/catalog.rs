use askama::Template;
use salvo::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    auth::{Group, User},
    db::filter_check::{FilterTarget, ensure_filter_can_be_saved},
    error::{AppError, AppResult},
    get_auth, get_cache_wrapper, get_catalog, get_categories, get_db_registry,
    html::utils::{BaseTemplateData, make_base},
    models::{
        catalog::{Layer, StateLayer},
        category::Category,
    },
    services::utils::suggest_copy_name,
};

#[derive(Template)]
#[template(path = "admin/catalog/catalog.html")]
struct CatalogTemplate<'a> {
    current_user: &'a User,
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "admin/catalog/layers/new.html")]
struct NewLayerTemplate {
    categories: Vec<Category>,
    groups: Vec<Group>,
    databases: Vec<(String, String)>,
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "admin/catalog/layers/edit.html")]
struct EditLayerTemplate {
    layer: Layer,
    /// Renders the form as "new layer prefilled from `layer`" instead of an edit.
    is_clone: bool,
    categories: Vec<Category>,
    groups: Vec<Group>,
    databases: Vec<(String, String)>,
    base: BaseTemplateData,
}

/// Optional number inputs are submitted as an empty string when left blank;
/// treat that as "not set" instead of a parse error.
fn blank_as_none<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(v) => v.parse().map(Some).map_err(serde::de::Error::custom),
    }
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
struct NewLayer<'a> {
    id: String,
    category: String,
    database_id: String,
    geometry: &'a str,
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
    point_clustering: Option<bool>,
    #[serde(default, deserialize_with = "blank_as_none")]
    point_cluster_radius: Option<u32>,
    #[serde(default, deserialize_with = "blank_as_none")]
    point_cluster_min_points: Option<u32>,
    #[serde(default, deserialize_with = "blank_as_none")]
    point_cluster_max_zoom: Option<u32>,
    buffer_do_not_simplify: Option<u32>,
    extent_do_not_simplify: Option<u32>,
    clip_geom: Option<bool>,
    delete_cache_on_start: Option<bool>,
    /// max_cache_age: on seconds: default 0 -> infinite
    max_cache_age: Option<u64>,
    max_records: Option<u64>,
    published: bool,
    groups: Option<Vec<String>>,
}

#[handler]
pub async fn catalog_page(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, user) = make_base(depot).await;
    let Some(current_user) = user else {
        res.render(Redirect::other("/login"));
        res.status_code(StatusCode::FOUND);
        return Ok(());
    };
    let template = CatalogTemplate {
        current_user: &current_user,
        base,
    };
    let html_render = template.render()?;
    res.render(Text::Html(html_render));
    Ok(())
}

#[handler]
pub async fn new_layer_page(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let categories = get_categories().await.read().await;
    let auth = get_auth().await.read().await;
    let groups = auth.groups.clone();
    let databases = get_db_registry().list_databases();
    let (base, _) = make_base(depot).await;

    let template = NewLayerTemplate {
        categories: (categories).to_vec(),
        groups,
        databases,
        base,
    };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn edit_layer_page(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    render_layer_form(req, res, depot, false).await
}

/// Opens the layer form prefilled with a copy of an existing layer. Nothing is
/// stored until the form is submitted to `create_layer`.
#[handler]
pub async fn clone_layer_page(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    render_layer_form(req, res, depot, true).await
}

async fn render_layer_form(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
    is_clone: bool,
) -> AppResult<()> {
    let (base, _) = make_base(depot).await;

    let categories = get_categories().await.read().await;
    let layer_id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("layer_id".to_string()))?;
    let catalog = get_catalog().await.read().await;
    let auth = get_auth().await.read().await;
    let groups = auth.groups.clone();
    let mut layer = catalog
        .find_layer_by_id(&layer_id, StateLayer::Any)
        .cloned()
        .ok_or(AppError::NotFound(format!("Layer {layer_id} not found")))?;
    if is_clone {
        let taken: Vec<&str> = catalog.layers.iter().map(|l| l.name.as_str()).collect();
        layer.name = suggest_copy_name(&layer.name, &taken);
    }
    let databases = get_db_registry().list_databases();
    let template = EditLayerTemplate {
        layer,
        is_clone,
        categories: (categories).to_vec(),
        groups,
        databases,
        base,
    };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn create_layer<'a>(res: &mut Response, layer_form: NewLayer<'a>) -> AppResult<()> {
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

    let uuid = Uuid::new_v4();
    let hex_string = uuid.simple().to_string();

    let category = Category::from_id(&layer_form.category).await;

    if let Err(err) = category {
        res.status_code(StatusCode::NOT_FOUND);
        return Err(err);
    }

    let category = category?;
    let auth = get_auth().await.read().await;

    let selected_groups: Vec<Group> = layer_form
        .groups
        .as_ref()
        .map(|groups| {
            groups
                .iter()
                .filter_map(|group_name| auth.find_group_by_name(group_name).cloned())
                .collect::<Vec<Group>>()
        })
        .unwrap_or_default();

    let layer = Layer {
        id: hex_string,
        category,
        database_id: layer_form.database_id,
        geometry: layer_form.geometry.to_string(),
        name: layer_form.name,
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
        point_clustering: layer_form.point_clustering.unwrap_or(false),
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
        groups: Some(selected_groups),
    };

    let mut catalog = get_catalog().await.write().await;
    let layer = catalog.add_layer(layer).await;

    if let Err(err) = layer {
        res.status_code(StatusCode::BAD_REQUEST);
        return Err(err);
    }

    res.headers_mut()
        .insert("content-type", "text/html".parse()?);
    res.render(Redirect::other("/admin/catalog"));
    Ok(())
}

#[handler]
pub async fn update_layer<'a>(res: &mut Response, layer_form: NewLayer<'a>) -> AppResult<()> {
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

    let category = Category::from_id(&layer_form.category).await;

    if let Err(err) = category {
        res.status_code(StatusCode::NOT_FOUND);
        return Err(err);
    }

    let category = category?;
    let auth = get_auth().await.read().await;

    let selected_groups: Vec<Group> = layer_form
        .groups
        .as_ref()
        .map(|groups| {
            groups
                .iter()
                .filter_map(|group_name| auth.find_group_by_name(group_name).cloned())
                .collect::<Vec<Group>>()
        })
        .unwrap_or_default();

    let layer_key = format!(
        "{}_{}",
        category.name,
        crate::services::utils::normalize_name(&layer_form.name)?
    );

    let layer = Layer {
        id: layer_form.id,
        category,
        database_id: layer_form.database_id,
        geometry: layer_form.geometry.to_string(),
        name: layer_form.name,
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
        point_clustering: layer_form.point_clustering.unwrap_or(false),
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
        groups: Some(selected_groups),
    };

    let mut catalog = get_catalog().await.write().await;
    let layer = catalog.update_layer(layer).await;

    if let Err(err) = layer {
        res.status_code(StatusCode::BAD_REQUEST);
        return Err(err);
    }

    // The layer config changed (fields, filter, sql_mode, ...): invalidate
    // its tile cache exactly like the manual "clear cache" action, so the
    // next request regenerates tiles from the DB with the updated columns.
    // See `invalidate_layer_tile_cache` for the cluster deferred-delay
    // rationale.
    crate::invalidate_layer_tile_cache(&layer_key).await?;

    res.headers_mut()
        .insert("content-type", "text/html".parse()?);
    res.render(Redirect::other("/admin/catalog"));
    Ok(())
}

#[handler]
pub async fn delete_layer<'a>(res: &mut Response, req: &mut Request) -> AppResult<()> {
    let layer_id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;
    let mut catalog = get_catalog().await.write().await;
    let layer = catalog.delete_layer(layer_id).await;

    if let Err(err) = layer {
        res.status_code(StatusCode::BAD_REQUEST);
        return Err(err);
    }

    res.render(Redirect::other("/admin/catalog"));
    Ok(())
}

#[handler]
pub async fn swich_published(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let layer_id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;

    let mut catalog = get_catalog().await.write().await; // 🔓 Bloque limitado

    let layer = catalog.swich_layer_published(&layer_id).await;

    if let Err(err) = layer {
        res.status_code(StatusCode::BAD_REQUEST);
        return Err(err);
    }

    res.headers_mut()
        .insert("content-type", "text/html".parse()?);
    res.render(Redirect::other("/admin/catalog"));
    Ok(())
}

#[handler]
pub async fn delete_layer_cache<'a>(res: &mut Response, req: &mut Request) -> AppResult<()> {
    let layer_id = req
        .param::<String>("id")
        .ok_or(AppError::RequestParamError("id".to_string()))?;

    let layer_name = {
        let catalog = get_catalog().await.read().await;
        if let Some(layer) = catalog.find_layer_by_id(&layer_id, StateLayer::Any) {
            // layer.name.clone()
            format!("{}_{}", layer.category.name, layer.name)
        } else {
            res.status_code(StatusCode::BAD_REQUEST);
            return Err(AppError::CacheNotFound(layer_id.to_string()));
        }
    };

    let cache_wrapper = get_cache_wrapper();
    cache_wrapper.delete_layer_cache(&layer_name).await?;

    res.render(Redirect::other("/admin/catalog"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use salvo::test::{ResponseExt, TestClient};

    #[handler]
    async fn echo(res: &mut Response, form: NewLayer<'_>) {
        res.render(format!(
            "{:?}|{:?}|{:?}|{:?}",
            form.point_clustering,
            form.point_cluster_radius,
            form.point_cluster_min_points,
            form.point_cluster_max_zoom
        ));
    }

    async fn post(body: &str) -> String {
        let service = Service::new(Router::with_path("l").post(echo));
        let mut resp = TestClient::post("http://127.0.0.1:5800/l")
            .add_header("content-type", "application/x-www-form-urlencoded", true)
            .raw_form(body.to_string())
            .send(&service)
            .await;
        resp.take_string().await.unwrap()
    }

    const BASE: &str = "id=i&category=c&database_id=d&geometry=points&name=n&alias=a&description=&schema=s&table=t&fields=a&published=true";

    #[tokio::test]
    async fn form_without_point_cluster_keys_yields_defaults() {
        assert_eq!(post(BASE).await, "None|None|None|None");
    }

    #[tokio::test]
    async fn form_with_empty_point_cluster_numbers_yields_none() {
        let body = format!(
            "{BASE}&point_clustering=false&point_cluster_radius=&point_cluster_min_points=&point_cluster_max_zoom="
        );
        assert_eq!(post(&body).await, "Some(false)|None|None|None");
    }

    #[tokio::test]
    async fn form_reads_point_cluster_values() {
        let body = format!(
            "{BASE}&point_clustering=true&point_cluster_radius=40&point_cluster_min_points=3&point_cluster_max_zoom=12"
        );
        assert_eq!(post(&body).await, "Some(true)|Some(40)|Some(3)|Some(12)");
    }

    fn render_form(is_clone: bool) -> String {
        EditLayerTemplate {
            layer: crate::models::catalog::tests::test_layer(),
            is_clone,
            categories: vec![],
            groups: vec![],
            databases: vec![],
            base: BaseTemplateData {
                is_auth: true,
                is_admin: true,
                translate: crate::i18n::I18n::new().get_all_translations("en-US"),
                version: "0.0.0-test",
            },
        }
        .render()
        .unwrap()
    }

    #[test]
    fn clone_form_creates_a_new_layer_prefilled_from_the_source() {
        let html = render_form(true);
        assert!(html.contains(r#"action="/admin/catalog/layers/create""#));
        assert!(!html.contains("/admin/catalog/layers/update"));
        assert!(!html.contains(r#"value="layer-1""#), "source id leaked");
        assert!(html.contains(r#"value="parcels""#));
        assert!(html.contains("Clone Layer"));
    }

    #[test]
    fn edit_form_still_updates_the_existing_layer() {
        let html = render_form(false);
        assert!(html.contains(r#"action="/admin/catalog/layers/update""#));
        assert!(html.contains(r#"value="layer-1""#));
        assert!(html.contains("Edit Layer"));
    }
}
