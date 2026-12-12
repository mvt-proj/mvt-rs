use crate::auth::Group;
use crate::config::system_settings::bump_config_version;
use crate::get_cf_pool;
use crate::models::{catalog::Layer, category::Category};
use sqlx::{Row, sqlite::SqlitePool};

pub async fn get_layers(pool: Option<&SqlitePool>) -> Result<Vec<Layer>, sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    let rows = sqlx::query(
        r#"
        SELECT
            l.*,
            c.id AS category_id,
            c.name AS category_name,
            c.description AS category_description,
            GROUP_CONCAT(g.id) AS group_ids,
            GROUP_CONCAT(g.name) AS group_names,
            GROUP_CONCAT(g.description) AS group_descriptions
        FROM
            layers l
        LEFT JOIN
            categories c ON l.category = c.id
        LEFT JOIN
            groups g ON ',' || l.groups || ',' LIKE '%,' || g.id || ',%'
        GROUP BY
            l.id, c.id
        ORDER BY
            c.name, l.name
        ;
        "#,
    )
    .fetch_all(pool)
    .await?;

    let mut layers = Vec::new();

    for row in rows {
        let id: String = row.get("id");
        let category = Category {
            id: row.get("category_id"),
            name: row.get("category_name"),
            description: row.get("category_description"),
        };
        let geometry: String = row.get("geometry");
        let name: String = row.get("name");
        let alias: String = row.get("alias");
        let description: String = row.get("description");
        let schema: String = row.get("schema");
        let table_name: String = row.get("table_name");
        let fields: String = row.get("fields");
        let filter: Option<String> = row.get("filter");
        let srid: Option<i32> = row.get("srid");
        let geom: Option<String> = row.get("geom");
        let label_layer: bool = row.get("label_layer");
        let sql_mode: Option<String> = row.get("sql_mode");
        let buffer: Option<i32> = row.get("buffer");
        let extent: Option<i32> = row.get("extent");
        let zmin: Option<i32> = row.get("zmin");
        let zmax: Option<i32> = row.get("zmax");
        let zoom_full_detail: Option<i32> = row.get("zoom_full_detail");
        let zoom_simplify: Option<i32> = row.get("zoom_simplify");
        let simplify_tolerance: Option<f64> = row.get("simplify_tolerance");
        let point_clustering: bool = row.get("point_clustering");
        let point_cluster_radius: Option<i32> = row.get("point_cluster_radius");
        let point_cluster_min_points: Option<i32> = row.get("point_cluster_min_points");
        let point_cluster_max_zoom: Option<i32> = row.get("point_cluster_max_zoom");
        let buffer_do_not_simplify: Option<i32> = row.get("buffer_do_not_simplify");
        let extent_do_not_simplify: Option<i32> = row.get("extent_do_not_simplify");
        let clip_geom: Option<bool> = row.get("clip_geom");
        let delete_cache_on_start: Option<bool> = row.get("delete_cache_on_start");
        let max_cache_age: Option<i64> = row.get("max_cache_age");
        let max_records: Option<i64> = row.get("max_records");
        let published: bool = row.get("published");
        let database_id: String = row.get("database_id");
        let url: Option<String> = row.get("url");

        let group_ids: Option<String> = row.get("group_ids");
        let group_names: Option<String> = row.get("group_names");
        let group_descriptions: Option<String> = row.get("group_descriptions");

        let mut groups: Vec<Group> = Vec::new();

        if let (Some(ids), Some(names), Some(descriptions)) =
            (group_ids, group_names, group_descriptions)
        {
            let ids_vec: Vec<String> = ids.split(',').map(|s| s.trim().to_string()).collect();
            let names_vec: Vec<String> = names.split(',').map(|s| s.trim().to_string()).collect();
            let descriptions_vec: Vec<String> = descriptions
                .split(',')
                .map(|s| s.trim().to_string())
                .collect();

            for (id, (name, description)) in ids_vec
                .iter()
                .zip(names_vec.iter().zip(descriptions_vec.iter()))
            {
                groups.push(Group {
                    id: id.clone(),
                    name: name.clone(),
                    description: description.clone(),
                });
            }
        }

        let fields_vec: Vec<String> = fields.split(',').map(|s| s.trim().to_string()).collect();

        layers.push(Layer {
            id,
            category,
            geometry,
            name,
            alias,
            description,
            schema,
            table_name,
            fields: fields_vec,
            filter,
            srid: srid.map(|v| v as u32),
            geom,
            label_layer,
            sql_mode,
            buffer: buffer.map(|v| v as u32),
            extent: extent.map(|v| v as u32),
            zmin: zmin.map(|v| v as u32),
            zmax: zmax.map(|v| v as u32),
            zoom_full_detail: zoom_full_detail.map(|v| v as u32),
            zoom_simplify: zoom_simplify.map(|v| v as u32),
            simplify_tolerance,
            point_clustering,
            point_cluster_radius: point_cluster_radius.map(|v| v as u32),
            point_cluster_min_points: point_cluster_min_points.map(|v| v as u32),
            point_cluster_max_zoom: point_cluster_max_zoom.map(|v| v as u32),
            buffer_do_not_simplify: buffer_do_not_simplify.map(|v| v as u32),
            extent_do_not_simplify: extent_do_not_simplify.map(|v| v as u32),
            clip_geom,
            delete_cache_on_start,
            max_cache_age: max_cache_age.map(|v| v as u64),
            max_records: max_records.map(|v| v as u64),
            published,
            database_id,
            url,
            groups: Some(groups),
        });
    }

    Ok(layers)
}

pub async fn create_layer(pool: Option<&SqlitePool>, layer: Layer) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    let fields = layer.fields.join(",");

    sqlx::query(
        "INSERT INTO layers (
            id, category, geometry, name, alias, description, schema, table_name, fields, filter, srid, geom,
            label_layer, sql_mode, buffer, extent, zmin, zmax, zoom_full_detail, zoom_simplify, simplify_tolerance,
            point_clustering, point_cluster_radius, point_cluster_min_points, point_cluster_max_zoom,
            buffer_do_not_simplify, extent_do_not_simplify, clip_geom,
            delete_cache_on_start, max_cache_age, max_records, published, database_id, url, groups
        ) VALUES (
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
        )",
    )
    .bind(&layer.id)
    .bind(&layer.category.id)
    .bind(&layer.geometry)
    .bind(&layer.name)
    .bind(&layer.alias)
    .bind(&layer.description)
    .bind(&layer.schema)
    .bind(&layer.table_name)
    .bind(fields)
    .bind(&layer.filter)
    .bind(layer.srid)
    .bind(&layer.geom)
    .bind(layer.label_layer)
    .bind(&layer.sql_mode)
    .bind(layer.buffer)
    .bind(layer.extent)
    .bind(layer.zmin)
    .bind(layer.zmax)
    .bind(layer.zoom_full_detail)
    .bind(layer.zoom_simplify)
    .bind(layer.simplify_tolerance)
    .bind(layer.point_clustering)
    .bind(layer.point_cluster_radius)
    .bind(layer.point_cluster_min_points)
    .bind(layer.point_cluster_max_zoom)
    .bind(layer.buffer_do_not_simplify)
    .bind(layer.extent_do_not_simplify)
    .bind(layer.clip_geom)
    .bind(layer.delete_cache_on_start)
    .bind(layer.max_cache_age.map(|v| v as i64))
    .bind(layer.max_records.unwrap_or(0) as i64)
    .bind(layer.published)
    .bind(&layer.database_id)
    .bind(&layer.url)
    .bind(
        layer
            .groups
            .as_ref()
            .map(|groups| {
                groups
                    .iter()
                    .map(|g| g.id.clone())
                    .collect::<Vec<String>>()
                    .join(",")
            })
            .unwrap_or_default(),
    )
    .execute(pool)
    .await?;

    bump_config_version(pool).await?;

    Ok(())
}

pub async fn update_layer(pool: Option<&SqlitePool>, layer: Layer) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    let fields = layer.fields.join(",");
    let group_ids = layer
        .groups
        .as_ref() // Convierte Option<Vec<Group>> en Option<&Vec<Group>>
        .map(|groups| {
            groups
                .iter()
                .map(|g| g.id.clone())
                .collect::<Vec<String>>()
                .join(",")
        })
        .unwrap_or_default();

    sqlx::query(
        "UPDATE layers SET
            category = ?, geometry = ?, name = ?, alias = ?, description = ?, schema = ?, table_name = ?, fields = ?,
            filter = ?, srid = ?, geom = ?, label_layer = ?, sql_mode = ?, buffer = ?, extent = ?, zmin = ?,
            zmax = ?, zoom_full_detail = ?, zoom_simplify = ?, simplify_tolerance = ?,
            point_clustering = ?, point_cluster_radius = ?, point_cluster_min_points = ?, point_cluster_max_zoom = ?,
            buffer_do_not_simplify = ?,
            extent_do_not_simplify = ?, clip_geom = ?, delete_cache_on_start = ?,
            max_cache_age = ?, max_records = ?, published = ?, database_id = ?, url = ?, groups = ? WHERE id = ?",
    )
    .bind(&layer.category.id)
    .bind(&layer.geometry)
    .bind(&layer.name)
    .bind(&layer.alias)
    .bind(&layer.description)
    .bind(&layer.schema)
    .bind(&layer.table_name)
    .bind(fields)
    .bind(&layer.filter)
    .bind(layer.srid)
    .bind(&layer.geom)
    .bind(layer.label_layer)
    .bind(&layer.sql_mode)
    .bind(layer.buffer)
    .bind(layer.extent)
    .bind(layer.zmin)
    .bind(layer.zmax)
    .bind(layer.zoom_full_detail)
    .bind(layer.zoom_simplify)
    .bind(layer.simplify_tolerance)
    .bind(layer.point_clustering)
    .bind(layer.point_cluster_radius)
    .bind(layer.point_cluster_min_points)
    .bind(layer.point_cluster_max_zoom)
    .bind(layer.buffer_do_not_simplify)
    .bind(layer.extent_do_not_simplify)
    .bind(layer.clip_geom)
    .bind(layer.delete_cache_on_start)
    .bind(layer.max_cache_age.map(|v| v as i64))
    .bind(layer.max_records.unwrap_or(0) as i64)
    .bind(layer.published)
    .bind(&layer.database_id)
    .bind(&layer.url)
    .bind(group_ids)
    .bind(&layer.id)
    .execute(pool)
    .await?;

    bump_config_version(pool).await?;

    Ok(())
}

pub async fn delete_layer(pool: Option<&SqlitePool>, layer_id: &str) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    // Cascade first: config DB declares no SQL FKs (see config/db.rs), so the
    // metadata record/links for this layer must be removed explicitly before
    // (or regardless of) the layer row itself. No separate version bump here
    // — the bump below covers the whole delete_layer operation.
    crate::config::metadata::delete_metadata_for_layer(pool, layer_id).await?;

    sqlx::query("DELETE FROM layers WHERE id = ?")
        .bind(layer_id)
        .execute(pool)
        .await?;

    bump_config_version(pool).await?;

    Ok(())
}

pub async fn switch_layer_published(
    pool: Option<&SqlitePool>,
    layer_id: &str,
) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    let row = sqlx::query("SELECT published FROM layers WHERE id = ?")
        .bind(layer_id)
        .fetch_one(pool)
        .await?;

    let published: bool = row.get("published");

    sqlx::query("UPDATE layers SET published = ? WHERE id = ?")
        .bind(!published)
        .bind(layer_id)
        .execute(pool)
        .await?;

    bump_config_version(pool).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::system_settings::get_config_version;
    use crate::config::test_support::in_memory_pool;
    use crate::models::category::Category;

    #[tokio::test]
    async fn delete_layer_bumps_version() {
        let pool = in_memory_pool().await;
        delete_layer(Some(&pool), "nonexistent").await.unwrap();
        assert_eq!(get_config_version(&pool).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn delete_layer_cascades_to_metadata_record_and_links() {
        use crate::config::metadata::{create_metadata_record, get_metadata_record_by_layer_id};
        use crate::models::metadata::{MetadataContact, MetadataLink, MetadataRecord};
        use time::macros::datetime;

        let pool = in_memory_pool().await;
        create_layer(Some(&pool), test_layer("l1")).await.unwrap();

        let record = MetadataRecord {
            id: "rec-1".to_string(),
            layer_id: "l1".to_string(),
            file_identifier: "file-1".to_string(),
            language: "spa".to_string(),
            character_set: None,
            topic_category: None,
            keywords: vec![],
            maintenance_frequency: None,
            restrictions: None,
            lineage: None,
            scale: None,
            spatial_resolution: None,
            status: None,
            edition: None,
            purpose: None,
            creation_date: None,
            publication_date: None,
            revision_date: None,
            temporal_extent_start: None,
            temporal_extent_end: None,
            credits: None,
            supplemental_information: None,
            metadata_date: datetime!(2026-08-27 12:00:00 UTC),
            workflow_status: "published".to_string(),
            links: vec![MetadataLink {
                id: "link-1".to_string(),
                protocol: "OGC:WMS".to_string(),
                url: "https://example.com/wms".to_string(),
                label: None,
            }],
            contacts: vec![
                MetadataContact {
                    id: "contact-1".to_string(),
                    individual_name: Some("Ana Perez".to_string()),
                    organisation_name: None,
                    position_name: None,
                    email: None,
                    phone: None,
                    role: "pointOfContact".to_string(),
                },
                MetadataContact {
                    id: "contact-2".to_string(),
                    individual_name: None,
                    organisation_name: Some("IGN".to_string()),
                    position_name: None,
                    email: None,
                    phone: None,
                    role: "custodian".to_string(),
                },
            ],
        };
        create_metadata_record(Some(&pool), &record).await.unwrap();

        delete_layer(Some(&pool), "l1").await.unwrap();

        let found = get_metadata_record_by_layer_id(Some(&pool), "l1")
            .await
            .unwrap();
        assert!(
            found.is_none(),
            "deleting the layer must cascade-delete its metadata record, links, and contacts"
        );

        let orphan_records: i64 = sqlx::query("SELECT COUNT(*) AS c FROM metadata_records")
            .fetch_one(&pool)
            .await
            .unwrap()
            .get("c");
        assert_eq!(
            orphan_records, 0,
            "no orphan metadata_records rows may remain"
        );

        let orphan_links: i64 = sqlx::query("SELECT COUNT(*) AS c FROM metadata_links")
            .fetch_one(&pool)
            .await
            .unwrap()
            .get("c");
        assert_eq!(orphan_links, 0, "no orphan metadata_links rows may remain");

        let orphan_contacts: i64 = sqlx::query("SELECT COUNT(*) AS c FROM metadata_contacts")
            .fetch_one(&pool)
            .await
            .unwrap()
            .get("c");
        assert_eq!(
            orphan_contacts, 0,
            "no orphan metadata_contacts rows may remain"
        );
    }

    fn test_layer(id: &str) -> Layer {
        Layer {
            id: id.to_string(),
            category: Category {
                id: "cat-1".to_string(),
                name: "public".to_string(),
                description: String::new(),
            },
            geometry: "polygons".to_string(),
            name: "layer".to_string(),
            alias: "Layer".to_string(),
            description: String::new(),
            database_id: "default".to_string(),
            schema: "public".to_string(),
            table_name: "t".to_string(),
            fields: vec![],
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

    #[tokio::test]
    async fn create_layer_with_no_max_records_defaults_to_zero() {
        let pool = in_memory_pool().await;
        create_layer(Some(&pool), test_layer("l1"))
            .await
            .expect("max_records: None must not violate the NOT NULL DEFAULT 0 column");

        let layers = get_layers(Some(&pool)).await.unwrap();
        assert_eq!(layers[0].max_records, Some(0));
    }

    #[tokio::test]
    async fn update_layer_with_no_max_records_defaults_to_zero() {
        let pool = in_memory_pool().await;
        create_layer(Some(&pool), test_layer("l1")).await.unwrap();

        let mut layer = test_layer("l1");
        layer.alias = "Updated".to_string();
        update_layer(Some(&pool), layer)
            .await
            .expect("max_records: None must not violate the NOT NULL DEFAULT 0 column");

        let layers = get_layers(Some(&pool)).await.unwrap();
        assert_eq!(layers[0].max_records, Some(0));
    }

    #[tokio::test]
    async fn create_layer_round_trips_zoom_full_detail() {
        let pool = in_memory_pool().await;
        let mut layer = test_layer("l1");
        layer.zoom_full_detail = Some(12);
        create_layer(Some(&pool), layer).await.unwrap();

        let layers = get_layers(Some(&pool)).await.unwrap();
        assert_eq!(layers[0].zoom_full_detail, Some(12));
    }

    #[tokio::test]
    async fn create_layer_round_trips_zoom_simplify_fields() {
        let pool = in_memory_pool().await;
        let mut layer = test_layer("l1");
        layer.zoom_simplify = Some(10);
        layer.simplify_tolerance = Some(25.5);
        create_layer(Some(&pool), layer).await.unwrap();

        let layers = get_layers(Some(&pool)).await.unwrap();
        assert_eq!(layers[0].zoom_simplify, Some(10));
        assert_eq!(layers[0].simplify_tolerance, Some(25.5));
    }

    #[test]
    fn layer_deserializes_without_point_clustering_key() {
        let mut value = serde_json::to_value(test_layer("l1")).unwrap();
        let obj = value.as_object_mut().unwrap();
        for key in [
            "point_clustering",
            "point_cluster_radius",
            "point_cluster_min_points",
            "point_cluster_max_zoom",
        ] {
            obj.remove(key);
        }
        let layer: Layer = serde_json::from_value(value).unwrap();
        assert!(!layer.point_clustering);
        assert_eq!(layer.point_cluster_radius, None);
        assert_eq!(layer.point_cluster_min_points, None);
        assert_eq!(layer.point_cluster_max_zoom, None);
    }

    #[tokio::test]
    async fn create_layer_round_trips_point_cluster_fields() {
        let pool = in_memory_pool().await;
        let mut layer = test_layer("l1");
        layer.point_clustering = true;
        layer.point_cluster_radius = Some(80);
        layer.point_cluster_min_points = Some(5);
        layer.point_cluster_max_zoom = Some(17);
        create_layer(Some(&pool), layer).await.unwrap();

        let layers = get_layers(Some(&pool)).await.unwrap();
        assert!(layers[0].point_clustering);
        assert_eq!(layers[0].point_cluster_radius, Some(80));
        assert_eq!(layers[0].point_cluster_min_points, Some(5));
        assert_eq!(layers[0].point_cluster_max_zoom, Some(17));
    }

    #[tokio::test]
    async fn update_layer_round_trips_point_cluster_fields() {
        let pool = in_memory_pool().await;
        create_layer(Some(&pool), test_layer("l1")).await.unwrap();

        let mut layer = test_layer("l1");
        layer.point_clustering = true;
        layer.point_cluster_radius = Some(80);
        layer.point_cluster_min_points = Some(5);
        layer.point_cluster_max_zoom = Some(17);
        update_layer(Some(&pool), layer).await.unwrap();

        let layers = get_layers(Some(&pool)).await.unwrap();
        assert!(layers[0].point_clustering);
        assert_eq!(layers[0].point_cluster_radius, Some(80));
        assert_eq!(layers[0].point_cluster_min_points, Some(5));
        assert_eq!(layers[0].point_cluster_max_zoom, Some(17));
    }
}
