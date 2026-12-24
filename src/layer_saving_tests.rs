//! Saving a layer, end to end: request, handler, SQLite and memory. The admin
//! form and the JSON API have separate handlers for the same job, so every
//! test runs against both.
use salvo::prelude::*;
use salvo::test::{ResponseExt, TestClient};
use serde_json::{Value, json};
use std::sync::LazyLock;
use tokio::runtime::Runtime;
use tokio::sync::{OnceCell, RwLock};

use crate::cache::cachewrapper::CacheWrapper;
use crate::config::{layers::get_layers, test_support::in_memory_pool};
use crate::db::connection::DbRegistry;
use crate::models::catalog::Catalog;

/// Category created by the migrations.
const CATEGORY_ID: &str = "cf8cdae0-78e8-490e-84bc-b75a5d1fa625";
const DATABASE: &str = "default";

/// The config pool is global and its only connection holds the whole in-memory
/// database, so it must not belong to the short-lived runtime of one test.
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().unwrap());

fn run(test: impl Future<Output = ()>) {
    RUNTIME.block_on(async {
        init_globals().await;
        test.await;
    });
}

/// Tests share this state and run in parallel: each uses its own layer names.
async fn init_globals() {
    static READY: OnceCell<()> = OnceCell::const_new();
    READY
        .get_or_init(|| async {
            let pool = in_memory_pool().await;
            sqlx::query("INSERT INTO groups (id, name, description) VALUES ('users', 'users', '')")
                .execute(&pool)
                .await
                .unwrap();
            crate::SQLITE_CONF.set(pool).unwrap();
            crate::CATALOG
                .set(RwLock::new(Catalog { layers: vec![] }))
                .unwrap();
            // No test here reaches PostgreSQL.
            crate::DB_REGISTRY.set(DbRegistry::empty()).unwrap();
            // Always the same directory, so that runs don't pile up.
            let dir = std::env::temp_dir().join("mvt-rs-layer-saving-tests");
            let empty = Catalog { layers: vec![] };
            let cache = CacheWrapper::initialize_cache(None, dir, empty, false).await;
            crate::CACHE_WRAPPER.set(cache.unwrap()).unwrap();
            crate::auth::test_support::ensure_auth();
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum Via {
    Form,
    Api,
}

const BOTH: [Via; 2] = [Via::Form, Via::Api];

impl Via {
    fn saved(self) -> StatusCode {
        match self {
            Via::Form => StatusCode::SEE_OTHER,
            Via::Api => StatusCode::OK,
        }
    }

    /// Creates the layer, or updates the one with `id`.
    async fn save(self, id: Option<&str>, layer: &Value) -> Response {
        use crate::{api::catalog as api, html::admin::catalog as html};
        let service = Service::new(
            Router::new()
                .push(Router::with_path("form/create").post(html::create_layer))
                .push(Router::with_path("form/update").post(html::update_layer))
                .push(Router::with_path("api").post(api::create_layer))
                .push(Router::with_path("api/{id}").put(api::update_layer)),
        );
        let host = "http://127.0.0.1:5800";
        let request = match (self, id) {
            (Via::Form, None) => TestClient::post(format!("{host}/form/create")),
            (Via::Form, Some(_)) => TestClient::post(format!("{host}/form/update")),
            (Via::Api, None) => TestClient::post(format!("{host}/api")),
            (Via::Api, Some(id)) => TestClient::put(format!("{host}/api/{id}")),
        };
        let request = match self {
            Via::Form => request.form(&form_fields(id, layer)),
            Via::Api => request.json(layer),
        };
        request
            .add_header("accept", "application/json", true)
            .send(&service)
            .await
    }
}

/// `layer` as a browser sends it: text only, and lists as repeated fields.
fn form_fields(id: Option<&str>, layer: &Value) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().map_or(value.to_string(), str::to_string);
    let mut fields = vec![("id".to_string(), id.unwrap_or_default().to_string())];
    for (key, value) in layer.as_object().unwrap() {
        match value {
            Value::Array(items) => fields.extend(items.iter().map(|i| (key.clone(), text(i)))),
            value => fields.push((key.clone(), text(value))),
        }
    }
    fields
}

fn minimal(name: &str) -> Value {
    json!({
        "category": CATEGORY_ID, "database_id": DATABASE, "geometry": "polygons",
        "name": name, "alias": "Alias", "description": "", "schema": "public",
        "table": "parcels", "fields": ["gid"], "published": true,
    })
}

fn with(mut layer: Value, changes: Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        layer[key] = value.clone();
    }
    layer
}

/// Every field, each number different from the others so that a mix-up shows.
fn complete(name: &str) -> Value {
    with(
        minimal(name),
        json!({
            "alias": "Parcelas", "description": "Con acentos: ñandú", "schema": "cadastre",
            "table": "plots", "fields": ["gid", "owner"], "srid": 5347, "geom": "the_geom",
            "label_layer": true, "sql_mode": "SQ", "buffer": 1, "extent": 2, "zmin": 3,
            "zmax": 4, "zoom_full_detail": 5, "zoom_simplify": 6, "simplify_tolerance": 7.5,
            "point_clustering": true, "point_cluster_radius": 8, "point_cluster_min_points": 9,
            "point_cluster_max_zoom": 10, "buffer_do_not_simplify": 11,
            "extent_do_not_simplify": 12, "clip_geom": true, "delete_cache_on_start": false,
            "max_cache_age": 13, "max_records": 14, "published": false, "groups": ["users"],
        }),
    )
}

/// The layer `complete` describes, as it is stored.
fn stored_complete(id: &str, name: &str) -> Value {
    let mut layer = complete(name);
    let fields = layer.as_object_mut().unwrap();
    let table = fields.remove("table").unwrap();
    fields.insert("table_name".to_string(), table);
    with(
        layer,
        json!({
            "id": id, "filter": null, "source": null,
            "category": { "id": CATEGORY_ID, "name": "public", "description": "public category" },
            "groups": [{ "id": "users", "name": "users", "description": "" }],
        }),
    )
}

async fn in_database(name: &str) -> Vec<Value> {
    let layers = get_layers(None).await.unwrap();
    named(&layers, name)
}

async fn in_memory(name: &str) -> Vec<Value> {
    named(&crate::get_catalog().await.read().await.layers, name)
}

fn named(layers: &[crate::models::catalog::Layer], name: &str) -> Vec<Value> {
    layers
        .iter()
        .filter(|layer| layer.name == name)
        .map(|layer| serde_json::to_value(layer).unwrap())
        .collect()
}

/// Creates a layer and returns its id.
async fn existing(via: Via, layer: &Value) -> String {
    let res = via.save(None, layer).await;
    assert_eq!(res.status_code.unwrap(), via.saved(), "{via:?}");
    let stored = in_database(layer["name"].as_str().unwrap()).await;
    assert_eq!(stored.len(), 1, "{via:?}");
    stored[0]["id"].as_str().unwrap().to_string()
}

fn unique(test: &str, via: Via) -> String {
    format!("{test}_{via:?}").to_lowercase()
}

#[test]
fn creating_stores_every_field() {
    run(async {
        for via in BOTH {
            let name = unique("create_all", via);
            let id = existing(via, &complete(&name)).await;
            let expected = vec![stored_complete(&id, &name)];
            assert_eq!(in_database(&name).await, expected, "{via:?}");
            assert_eq!(in_memory(&name).await, expected, "{via:?}");
        }
    });
}

#[test]
fn updating_replaces_every_field() {
    run(async {
        for via in BOTH {
            let name = unique("update_all", via);
            let id = existing(via, &minimal(&name)).await;
            let res = via.save(Some(&id), &complete(&name)).await;
            assert_eq!(res.status_code.unwrap(), via.saved(), "{via:?}");
            let expected = vec![stored_complete(&id, &name)];
            assert_eq!(in_database(&name).await, expected, "{via:?}");
            assert_eq!(in_memory(&name).await, expected, "{via:?}");
        }
    });
}

#[test]
fn updating_clears_the_fields_left_out() {
    run(async {
        for via in BOTH {
            let name = unique("update_clears", via);
            let id = existing(via, &complete(&name)).await;
            via.save(Some(&id), &minimal(&name)).await;
            let layer = in_database(&name).await.remove(0);
            for field in ["srid", "geom", "zmin", "simplify_tolerance", "clip_geom"] {
                assert_eq!(layer[field], Value::Null, "{via:?} {field}");
            }
            assert_eq!(layer["point_clustering"], json!(false), "{via:?}");
            assert_eq!(layer["groups"], json!([]), "{via:?}");
        }
    });
}

#[test]
fn the_name_is_normalized() {
    run(async {
        for via in BOTH {
            let typed = format!("Año Catastral {via:?}");
            let name = unique("ano_catastral", via);
            let res = via.save(None, &minimal(&typed)).await;
            assert_eq!(res.status_code.unwrap(), via.saved(), "{via:?}");
            assert_eq!(in_database(&name).await.len(), 1, "{via:?}");
            assert_eq!(in_memory(&name).await.len(), 1, "{via:?}");
        }
    });
}

#[test]
fn an_invalid_layer_is_rejected_and_nothing_changes() {
    run(async {
        for via in BOTH {
            let name = unique("rejected", via);
            let kept = unique("kept", via);
            let id = existing(via, &complete(&kept)).await;
            for (changes, status) in [
                (
                    json!({ "filter": "1=1; DROP TABLE x" }),
                    StatusCode::BAD_REQUEST,
                ),
                (json!({ "filter": "(gid > 1" }), StatusCode::BAD_REQUEST),
                (json!({ "name": "!!!" }), StatusCode::BAD_REQUEST),
                (json!({ "category": "missing" }), StatusCode::NOT_FOUND),
                (
                    json!({ "geometry": "points", "label_layer": true }),
                    StatusCode::BAD_REQUEST,
                ),
            ] {
                let layer = with(minimal(&name), changes.clone());
                for id in [None, Some(id.as_str())] {
                    let res = via.save(id, &layer).await;
                    assert_eq!(res.status_code.unwrap(), status, "{via:?} {id:?} {changes}");
                }
            }
            assert!(in_database(&name).await.is_empty(), "{via:?}");
            assert!(in_memory(&name).await.is_empty(), "{via:?}");
            let expected = vec![stored_complete(&id, &kept)];
            assert_eq!(in_database(&kept).await, expected, "{via:?}");
            assert_eq!(in_memory(&kept).await, expected, "{via:?}");
        }
    });
}

#[test]
fn a_filter_that_cannot_be_checked_is_saved_with_a_notice() {
    run(async {
        for via in BOTH {
            let name = unique("unchecked", via);
            let layer = with(minimal(&name), json!({ "filter": "gid > 1" }));
            let created = via.save(None, &layer).await;
            let stored = in_database(&name).await.remove(0);
            assert_eq!(stored["filter"], "gid > 1", "{via:?}");
            let id = stored["id"].as_str().unwrap();
            let updated = via.save(Some(id), &layer).await;
            for res in [created, updated] {
                assert_eq!(res.status_code.unwrap(), via.saved(), "{via:?}");
                assert_eq!(res.headers()["x-filter-check"], "skipped", "{via:?}");
            }
        }
    });
}

#[test]
fn updating_invalidates_the_cached_tiles() {
    run(async {
        let cache = crate::get_cache_wrapper();
        for via in BOTH {
            let name = unique("cached", via);
            let key = format!("public_{name}");
            let id = existing(via, &minimal(&name)).await;
            cache.write_tile(&key, 1, 0, 0, b"old", 0).await.unwrap();
            let version = cache.get_layer_version(&key).await;

            via.save(Some(&id), &minimal(&name)).await;

            assert!(
                cache.get_tile(&key, 1, 0, 0, 0).await.is_none(),
                "{via:?}: old tile still served"
            );
            assert!(cache.get_layer_version(&key).await > version, "{via:?}");
        }
    });
}

// Dropping the unknown name could leave the layer without groups: public.
#[test]
fn an_unknown_group_is_rejected_and_nothing_changes() {
    run(async {
        for via in BOTH {
            let name = unique("unknown_group", via);
            let kept = unique("kept_group", via);
            let id = existing(via, &complete(&kept)).await;
            for groups in [json!(["typo"]), json!(["users", "typo"])] {
                let layer = with(minimal(&name), json!({ "groups": groups }));
                for id in [None, Some(id.as_str())] {
                    let mut res = via.save(id, &layer).await;
                    assert_eq!(
                        res.status_code.unwrap(),
                        StatusCode::BAD_REQUEST,
                        "{via:?} {id:?} {groups}"
                    );
                    let body = res.take_string().await.unwrap();
                    assert!(body.contains("Group 'typo' does not exist"), "{body}");
                }
            }
            assert!(in_database(&name).await.is_empty(), "{via:?}");
            assert!(in_memory(&name).await.is_empty(), "{via:?}");
            let expected = vec![stored_complete(&id, &kept)];
            assert_eq!(in_database(&kept).await, expected, "{via:?}");
            assert_eq!(in_memory(&kept).await, expected, "{via:?}");
        }
    });
}

#[test]
fn updating_a_deleted_layer_is_an_error() {
    run(async {
        for via in BOTH {
            let name = unique("deleted", via);
            let mut res = via.save(Some("deleted-id"), &minimal(&name)).await;
            assert_eq!(res.status_code.unwrap(), StatusCode::NOT_FOUND, "{via:?}");
            let body: Value = res.take_json().await.unwrap();
            assert_eq!(body["error"], "Layer deleted-id not found", "{via:?}");
            assert!(in_database(&name).await.is_empty(), "{via:?}");
            assert!(in_memory(&name).await.is_empty(), "{via:?}");
        }
    });
}
