// use anyhow::Ok;
use askama::Template;
use salvo::prelude::*;

use crate::{
    db::{
        filter_check::{FilterCheck, FilterCount, FilterTarget, check_filter, count_matching},
        metadata::{
            Field, GeometryIndexStatus, Schema, Srid, Table, query_fields, query_schemas,
            query_spatial_index_status, query_srid, query_tables, suggested_spatial_index_sql,
        },
    },
    error::{AppError, AppResult},
    get_plugin_registry,
    html::utils::{BaseTemplateData, make_base},
    models::category::Category,
    services::utils::normalize_name,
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

#[derive(Template)]
#[template(path = "admin/database/filter_test.html")]
struct FilterTestTemplate {
    base: BaseTemplateData,
    check: FilterCheck,
    /// Only when the records were counted.
    count: Option<FilterCount>,
    has_plugin: bool,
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

/// Checks the filter typed in the layer form, without saving anything. With
/// `count=true` it also counts the records that match.
#[handler]
pub async fn filter_test(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    let database_id = req
        .form::<String>("database_id")
        .await
        .unwrap_or_else(|| "default".to_string());
    let schema = req
        .form::<String>("schema")
        .await
        .ok_or(AppError::RequestParamError("schema".to_string()))?;
    let table = req
        .form::<String>("table")
        .await
        .ok_or(AppError::RequestParamError("table".to_string()))?;
    let filter = req.form::<String>("filter").await.unwrap_or_default();
    let category_id = req.form::<String>("category").await.unwrap_or_default();
    let name = req.form::<String>("name").await.unwrap_or_default();
    let with_count = req.form::<bool>("count").await.unwrap_or(false);

    let target = FilterTarget {
        database_id: &database_id,
        schema: &schema,
        table: &table,
        filter: &filter,
    };
    let mut check = check_filter(&target).await;
    let mut count = None;
    if with_count && check == FilterCheck::Valid {
        match count_matching(&target).await {
            Ok(counted) => count = Some(counted),
            Err(outcome) => check = outcome,
        }
    }

    let (base, _) = make_base(depot).await;
    let template = FilterTestTemplate {
        base,
        check,
        count,
        has_plugin: has_plugin(&category_id, &name).await,
    };
    res.render(Text::Html(template.render()?));
    Ok(())
}

/// Whether an active Lua plugin filters the layer. The form may not name a
/// valid layer yet, which means no.
async fn has_plugin(category_id: &str, name: &str) -> bool {
    let (Ok(category), Ok(name)) = (Category::from_id(category_id).await, normalize_name(name))
    else {
        return false;
    };
    get_plugin_registry().has_plugin(&format!("{}_{name}", category.name), &category.name)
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

    fn render_test(
        lang: &str,
        check: FilterCheck,
        count: Option<(i64, i64)>,
        plugin: bool,
    ) -> String {
        FilterTestTemplate {
            base: BaseTemplateData {
                is_auth: true,
                is_admin: true,
                translate: I18n::new().get_all_translations(lang),
                version: "0.0.0-test",
            },
            check,
            count: count.map(|(matching, total)| FilterCount::Counted {
                matching,
                total,
                millis: 7,
            }),
            has_plugin: plugin,
        }
        .render()
        .unwrap()
    }

    #[test]
    fn filter_test_reports_each_outcome() {
        for lang in LOCALES {
            for (check, outcome) in [
                (FilterCheck::Valid, "valid"),
                (FilterCheck::Invalid("reason".into()), "invalid"),
                (FilterCheck::Unchecked("reason".into()), "unchecked"),
            ] {
                let has_reason = check != FilterCheck::Valid;
                let html = render_test(lang, check, None, false);
                assert!(html.contains(&format!("data-filter-outcome=\"{outcome}\"")));
                assert_eq!(html.contains("reason"), has_reason);
            }
        }
    }

    #[test]
    fn filter_test_warns_only_when_a_table_with_rows_has_no_match() {
        for lang in LOCALES {
            let render = |count| render_test(lang, FilterCheck::Valid, Some(count), false);
            assert!(render((0, 300)).contains("is-warning"));
            assert!(!render((0, 0)).contains("is-warning"));
            assert!(!render((12, 300)).contains("is-warning"));
        }
    }

    #[test]
    fn filter_test_escapes_the_database_message() {
        let html = render_test(
            "en-US",
            FilterCheck::Invalid("<b>\"x\"</b>".into()),
            None,
            false,
        );
        assert!(!html.contains("<b>"), "{html}");
    }

    #[test]
    fn filter_test_mentions_an_active_plugin() {
        for lang in LOCALES {
            let without = render_test(lang, FilterCheck::Valid, None, false);
            let with = render_test(lang, FilterCheck::Valid, None, true);
            assert!(with.contains("Lua") && !without.contains("Lua"));
        }
    }

    // `translate[..]` panics on a missing key, so this covers the form's texts.
    #[test]
    fn filter_form_texts_exist_in_every_language() {
        for lang in LOCALES {
            let texts = I18n::new().get_all_translations(lang);
            for key in [
                "filter-test",
                "filter-testing",
                "filter-session-expired",
                "toast-saved-filter-unchecked",
            ] {
                assert!(texts.contains_key(key), "{lang}: {key}");
            }
        }
    }
}
