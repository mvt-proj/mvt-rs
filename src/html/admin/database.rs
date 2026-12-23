// use anyhow::Ok;
use askama::Template;
use salvo::prelude::*;

use crate::{
    db::metadata::{
        Field, GeometryIndexStatus, Schema, Srid, Table, query_fields, query_schemas,
        query_spatial_index_status, query_srid, query_tables, suggested_spatial_index_sql,
    },
    error::{AppError, AppResult},
    html::utils::{BaseTemplateData, make_base},
};

#[derive(Template)]
#[template(path = "admin/database/schemas.html")]
struct SchemaTemplate<'a> {
    schemas: &'a Vec<Schema>,
    schema_selected: String,
}

#[derive(Template)]
#[template(path = "admin/database/tables.html")]
struct TableTemplate<'a> {
    tables: &'a Vec<Table>,
    table_selected: String,
}

#[derive(Template)]
#[template(path = "admin/database/fields.html")]
struct FieldTemplate<'a> {
    fields: &'a Vec<Field>,
    fields_selected: Vec<String>,
}

#[derive(Template)]
#[template(path = "admin/database/srid.html")]
struct SRIDTemplate<'a> {
    srid: &'a Srid,
}

#[derive(Template)]
#[template(path = "admin/database/spatial_index.html")]
struct SpatialIndexTemplate {
    base: BaseTemplateData,
    status: GeometryIndexStatus,
    suggested_sql: String,
}

#[handler]
pub async fn schemas(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let schema_selected = req.query::<String>("schema_selected").unwrap_or_default();
    let db_id = req
        .query::<String>("database_id")
        .unwrap_or_else(|| "default".to_string());

    tracing::debug!(
        "Loading schemas for DB: {}, selected: {}",
        db_id,
        schema_selected
    );

    let rv = query_schemas(&db_id).await?;

    for s in &rv {
        tracing::debug!("Schema available: {}", s.name);
    }

    let template = SchemaTemplate {
        schemas: &rv,
        schema_selected,
    };
    let html_render = template.render()?;
    res.render(Text::Html(html_render));
    Ok(())
}

#[handler]
pub async fn tables(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let db_id = req
        .query::<String>("database_id")
        .unwrap_or_else(|| "default".to_string());
    let schema = req
        .query::<String>("schema")
        .ok_or(AppError::RequestParamError("schema".to_string()))?;
    let table_selected = req.query::<String>("table_selected").unwrap_or_default();

    let rv = query_tables(&db_id, schema).await?;
    let template = TableTemplate {
        tables: &rv,
        table_selected,
    };
    let html_render = template.render()?;
    res.render(Text::Html(html_render));
    Ok(())
}

#[handler]
pub async fn fields(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let db_id = req
        .query::<String>("database_id")
        .unwrap_or_else(|| "default".to_string());
    let schema = req
        .query::<String>("schema")
        .ok_or(AppError::RequestParamError("schema".to_string()))?;
    let table = req
        .query::<String>("table")
        .ok_or(AppError::RequestParamError("table".to_string()))?;
    let fields_selected_vec = req
        .query::<Vec<String>>("fields_selected")
        .unwrap_or_default();

    let fields_selected: Vec<String> = fields_selected_vec
        .first()
        .map(|fields_selected_str| {
            fields_selected_str
                .split(',')
                .map(|s| s.trim().to_string())
                .collect()
        })
        .unwrap_or_default();

    let rv = query_fields(&db_id, schema, table).await?;

    let template = FieldTemplate {
        fields: &rv,
        fields_selected,
    };
    let html_render = template.render()?;
    res.render(Text::Html(html_render));
    Ok(())
}

#[handler]
pub async fn srid(req: &mut Request, res: &mut Response) -> AppResult<()> {
    let db_id = req
        .query::<String>("database_id")
        .unwrap_or_else(|| "default".to_string());
    let schema = req
        .query::<String>("schema")
        .ok_or(AppError::RequestParamError("schema".to_string()))?;
    let table = req
        .query::<String>("table")
        .ok_or(AppError::RequestParamError("table".to_string()))?;
    let geometry = req
        .query::<String>("geometry")
        .ok_or(AppError::RequestParamError("geometry".to_string()))?;
    let rv = query_srid(&db_id, schema, table, geometry).await?;

    let template = SRIDTemplate { srid: &rv };
    let html_render = template.render()?;
    res.render(Text::Html(html_render));
    Ok(())
}

#[handler]
pub async fn spatial_index(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    let db_id = req
        .query::<String>("database_id")
        .unwrap_or_else(|| "default".to_string());
    let schema = req
        .query::<String>("schema")
        .ok_or(AppError::RequestParamError("schema".to_string()))?;
    let table = req
        .query::<String>("table")
        .ok_or(AppError::RequestParamError("table".to_string()))?;
    let geometry = req
        .query::<String>("geometry")
        .ok_or(AppError::RequestParamError("geometry".to_string()))?;

    let suggested_sql = suggested_spatial_index_sql(&schema, &table, &geometry);
    let status = query_spatial_index_status(&db_id, schema, table, geometry).await?;

    let (base, _) = make_base(depot).await;
    let template = SpatialIndexTemplate {
        base,
        status,
        suggested_sql,
    };
    let html_render = template.render()?;
    res.render(Text::Html(html_render));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    const LOCALES: [&str; 6] = ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"];

    fn render(lang: &str, status: GeometryIndexStatus) -> String {
        SpatialIndexTemplate {
            base: BaseTemplateData {
                is_auth: true,
                is_admin: true,
                translate: I18n::new().get_all_translations(lang),
                version: "0.0.0-test",
            },
            status,
            suggested_sql: "CREATE INDEX suggested".to_string(),
        }
        .render()
        .unwrap()
    }

    #[test]
    fn only_a_missing_index_suggests_creating_one() {
        for lang in LOCALES {
            assert!(render(lang, GeometryIndexStatus::Missing).contains("CREATE INDEX suggested"));
            for status in [
                GeometryIndexStatus::Indexed,
                GeometryIndexStatus::Unverifiable,
                GeometryIndexStatus::NotFound,
            ] {
                assert!(!render(lang, status).contains("CREATE INDEX"));
            }
        }
    }

    #[test]
    fn every_status_but_indexed_shows_its_own_notice() {
        for lang in LOCALES {
            assert_eq!(render(lang, GeometryIndexStatus::Indexed).trim(), "");
            let unverifiable = render(lang, GeometryIndexStatus::Unverifiable);
            let not_found = render(lang, GeometryIndexStatus::NotFound);
            assert!(unverifiable.contains("is-warning"));
            assert!(not_found.contains("is-warning"));
            assert_ne!(unverifiable, not_found);
        }
    }
}
