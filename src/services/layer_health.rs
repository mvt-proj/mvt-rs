//! Checks the tables behind the catalog's layers, for the admin home page.

use crate::{
    db::{
        connection::DbRegistry,
        metadata::{GeometryIndexStatus, query_spatial_index_statuses},
    },
    models::catalog::Layer,
};
use futures::future::join_all;
use std::{collections::BTreeMap, time::Duration};

/// How long a database may take before it is reported as not responding.
const DATABASE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerRef {
    pub id: String,
    pub category: String,
    pub name: String,
    /// `schema.table.geometry`
    pub location: String,
}

impl From<&Layer> for LayerRef {
    fn from(layer: &Layer) -> Self {
        Self {
            id: layer.id.clone(),
            category: layer.category.name.clone(),
            name: layer.name.clone(),
            location: format!("{}.{}.{}", layer.schema, layer.table_name, layer.get_geom()),
        }
    }
}

#[derive(Debug, Default)]
pub struct LayerHealth {
    pub missing_index: Vec<LayerRef>,
    pub not_found: Vec<LayerRef>,
    pub unverifiable: usize,
    pub failed_databases: Vec<String>,
}

impl LayerHealth {
    /// Unverifiable layers are informative, not a problem.
    pub fn is_healthy(&self) -> bool {
        self.missing_index.is_empty()
            && self.not_found.is_empty()
            && self.failed_databases.is_empty()
    }
}

type LayerStatuses = Vec<(LayerRef, GeometryIndexStatus)>;

/// Merges the per-database results; `None` means the database failed.
fn summarize(results: Vec<(String, Option<LayerStatuses>)>) -> LayerHealth {
    let mut health = LayerHealth::default();
    for (database, statuses) in results {
        let Some(statuses) = statuses else {
            health.failed_databases.push(database);
            continue;
        };
        for (layer, status) in statuses {
            match status {
                GeometryIndexStatus::Indexed => {}
                GeometryIndexStatus::Missing => health.missing_index.push(layer),
                GeometryIndexStatus::Unverifiable => health.unverifiable += 1,
                GeometryIndexStatus::NotFound => health.not_found.push(layer),
            }
        }
    }
    for list in [&mut health.missing_index, &mut health.not_found] {
        list.sort_by(|a, b| (&a.category, &a.name).cmp(&(&b.category, &b.name)));
    }
    health
}

/// Checks every layer with one query per database. Databases are checked
/// concurrently, so one that is down can't delay or hide the others.
pub async fn check_layers(layers: &[Layer], registry: &DbRegistry) -> LayerHealth {
    let mut by_database: BTreeMap<&str, Vec<&Layer>> = BTreeMap::new();
    for layer in layers {
        by_database
            .entry(&layer.database_id)
            .or_default()
            .push(layer);
    }

    let checks = by_database
        .into_iter()
        .map(|(database, layers)| async move {
            (
                database.to_string(),
                check_database(database, &layers, registry).await,
            )
        });
    summarize(join_all(checks).await)
}

async fn check_database(
    database: &str,
    layers: &[&Layer],
    registry: &DbRegistry,
) -> Option<LayerStatuses> {
    let Some(pool) = registry.get_pool(database) else {
        tracing::warn!("Layer check: database '{database}' is not configured");
        return None;
    };
    let targets: Vec<_> = layers
        .iter()
        .map(|l| (l.schema.clone(), l.table_name.clone(), l.get_geom()))
        .collect();

    let query = query_spatial_index_statuses(pool, &targets);
    match tokio::time::timeout(DATABASE_TIMEOUT, query).await {
        Ok(Ok(statuses)) => Some(
            layers
                .iter()
                .map(|l| LayerRef::from(*l))
                .zip(statuses)
                .collect(),
        ),
        Ok(Err(e)) => {
            tracing::warn!("Layer check failed on database '{database}': {e}");
            None
        }
        Err(_) => {
            tracing::warn!("Layer check timed out on database '{database}'");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GeometryIndexStatus::*;

    fn layer(name: &str) -> LayerRef {
        LayerRef {
            id: format!("id-{name}"),
            category: "public".to_string(),
            name: name.to_string(),
            location: format!("public.{name}.geom"),
        }
    }

    #[test]
    fn summarize_sorts_layers_by_status() {
        let health = summarize(vec![(
            "default".to_string(),
            Some(vec![
                (layer("ok"), Indexed),
                (layer("slow_b"), Missing),
                (layer("slow_a"), Missing),
                (layer("view"), Unverifiable),
                (layer("gone"), NotFound),
            ]),
        )]);
        assert_eq!(health.missing_index, [layer("slow_a"), layer("slow_b")]);
        assert_eq!(health.not_found, [layer("gone")]);
        assert_eq!(health.unverifiable, 1);
        assert!(health.failed_databases.is_empty());
        assert!(!health.is_healthy());
    }

    #[test]
    fn summarize_keeps_results_when_another_database_fails() {
        let health = summarize(vec![
            ("a".to_string(), None),
            ("b".to_string(), Some(vec![(layer("slow"), Missing)])),
        ]);
        assert_eq!(health.failed_databases, ["a"]);
        assert_eq!(health.missing_index, [layer("slow")]);
    }

    #[test]
    fn unverifiable_layers_alone_are_healthy() {
        let health = summarize(vec![(
            "default".to_string(),
            Some(vec![(layer("view"), Unverifiable)]),
        )]);
        assert_eq!(health.unverifiable, 1);
        assert!(health.is_healthy());
    }
}
