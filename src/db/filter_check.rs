//! Checks a layer's SQL filter against its table before the layer is saved.

use std::time::{Duration, Instant};

use salvo::{Response, http::HeaderValue};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::time::timeout;

use crate::{
    db::metadata::escape_identifier,
    error::{AppError, AppResult},
    filters::and_clauses,
    get_db_registry,
    services::utils::validate_filter,
};

/// Every query runs read-only and for at most 5 seconds.
const BEGIN_SQL: &str = "BEGIN READ ONLY; SET LOCAL statement_timeout = 5000";
/// Limit for a whole operation, including getting a connection: with the
/// database down, the pool alone would wait much longer.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(6);
/// SQLSTATE `query_canceled`: the statement timeout was reached.
const QUERY_CANCELED: &str = "57014";

/// What is known about a filter.
#[derive(Debug, PartialEq)]
pub enum FilterCheck {
    Valid,
    /// Tiles would fail with it; carries the reason.
    Invalid(String),
    /// The database couldn't answer, which says nothing about the filter.
    Unchecked(String),
}

#[derive(Debug, PartialEq)]
pub enum FilterCount {
    Counted {
        matching: i64,
        total: i64,
        millis: u64,
    },
    TimedOut,
}

pub struct FilterTarget<'a> {
    pub database_id: &'a str,
    pub schema: &'a str,
    pub table: &'a str,
    pub filter: &'a str,
}

impl FilterTarget<'_> {
    fn relation(&self) -> String {
        format!(
            "{}.{}",
            escape_identifier(self.schema),
            escape_identifier(self.table)
        )
    }

    fn pool(&self) -> Result<PgPool, FilterCheck> {
        get_db_registry()
            .get_pool(self.database_id)
            .cloned()
            .ok_or_else(|| {
                FilterCheck::Unchecked(format!("Database '{}' not found", self.database_id))
            })
    }

    fn validate(&self) -> Result<(), FilterCheck> {
        validate_filter(self.filter).map_err(|e| {
            FilterCheck::Invalid(match e {
                AppError::SqlInjectionError(reason) => reason,
                other => other.to_string(),
            })
        })
    }
}

/// Plans the filter without running it. A blank filter is always valid.
pub async fn check_filter(target: &FilterTarget<'_>) -> FilterCheck {
    if target.filter.trim().is_empty() {
        return FilterCheck::Valid;
    }
    let plan = async {
        target.validate()?;
        let mut tx = begin(&target.pool()?).await?;
        sqlx::query(sqlx::AssertSqlSafe(check_sql(target)))
            .fetch_all(&mut *tx)
            .await
            .map_err(classify_error)?;
        tx.rollback().await.map_err(classify_error)
    };
    match timeout(TOTAL_TIMEOUT, plan).await {
        Ok(Ok(())) => FilterCheck::Valid,
        Ok(Err(outcome)) => outcome,
        Err(_) => no_answer(),
    }
}

/// Counts the rows that match. Reads the data, so it can also find errors that
/// planning can't, such as a failing cast. `Err` is never `Valid`.
pub async fn count_matching(target: &FilterTarget<'_>) -> Result<FilterCount, FilterCheck> {
    let count = async {
        target.validate()?;
        let mut tx = begin(&target.pool()?).await?;
        let start = Instant::now();
        let counted = sqlx::query_as::<_, (i64, i64)>(sqlx::AssertSqlSafe(count_sql(target)))
            .fetch_one(&mut *tx)
            .await;
        let millis = start.elapsed().as_millis() as u64;
        match counted {
            Ok((matching, total)) => {
                tx.rollback().await.map_err(classify_error)?;
                Ok(FilterCount::Counted {
                    matching,
                    total,
                    millis,
                })
            }
            Err(e) if sqlstate(&e).as_deref() == Some(QUERY_CANCELED) => Ok(FilterCount::TimedOut),
            Err(e) => Err(classify_error(e)),
        }
    };
    timeout(TOTAL_TIMEOUT, count)
        .await
        .unwrap_or_else(|_| Err(no_answer()))
}

/// Rejects saving a layer whose filter is broken. When the database can't tell,
/// saving goes on and the response says so. Call it before locking the catalog:
/// it may take as long as `TOTAL_TIMEOUT`.
pub async fn ensure_filter_can_be_saved(
    target: &FilterTarget<'_>,
    res: &mut Response,
) -> AppResult<()> {
    allow_saving(check_filter(target).await, res)
}

fn allow_saving(check: FilterCheck, res: &mut Response) -> AppResult<()> {
    match check {
        FilterCheck::Valid => Ok(()),
        FilterCheck::Invalid(reason) => Err(AppError::InvalidInput(reason)),
        FilterCheck::Unchecked(reason) => {
            tracing::warn!(reason, "Saving a layer whose filter could not be checked");
            res.headers_mut()
                .insert("x-filter-check", HeaderValue::from_static("skipped"));
            Ok(())
        }
    }
}

async fn begin(pool: &PgPool) -> Result<Transaction<'static, Postgres>, FilterCheck> {
    pool.begin_with(BEGIN_SQL).await.map_err(classify_error)
}

fn no_answer() -> FilterCheck {
    FilterCheck::Unchecked("The database did not answer in time".to_string())
}

/// The filter is joined the same way as in tile queries.
fn check_sql(target: &FilterTarget) -> String {
    format!(
        "EXPLAIN SELECT 1 FROM {} WHERE {}",
        target.relation(),
        and_clauses(&[target.filter])
    )
}

fn count_sql(target: &FilterTarget) -> String {
    let clause = and_clauses(&[target.filter]);
    let matching = if clause.is_empty() {
        "count(*)".to_string()
    } else {
        format!("count(*) FILTER (WHERE {clause})")
    };
    format!("SELECT {matching}, count(*) FROM {}", target.relation())
}

fn sqlstate(error: &sqlx::Error) -> Option<String> {
    error
        .as_database_error()
        .and_then(|e| e.code())
        .map(|code| code.into_owned())
}

fn classify_error(error: sqlx::Error) -> FilterCheck {
    let message = error
        .as_database_error()
        .map_or_else(|| error.to_string(), |e| e.message().to_string());
    classify(sqlstate(&error).as_deref(), message)
}

fn classify(sqlstate: Option<&str>, message: String) -> FilterCheck {
    match sqlstate.and_then(|code| code.get(..2)) {
        // Data exception, or syntax error / unknown column / wrong type.
        Some("22" | "42") => FilterCheck::Invalid(message),
        _ => FilterCheck::Unchecked(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target<'a>(schema: &'a str, table: &'a str, filter: &'a str) -> FilterTarget<'a> {
        FilterTarget {
            database_id: "missing",
            schema,
            table,
            filter,
        }
    }

    #[test]
    fn check_sql_wraps_an_or_filter() {
        assert_eq!(
            check_sql(&target("public", "pts", "a = 1 OR b = 2")),
            r#"EXPLAIN SELECT 1 FROM "public"."pts" WHERE (a = 1 OR b = 2)"#
        );
    }

    #[test]
    fn count_sql_counts_total_and_matching() {
        assert_eq!(
            count_sql(&target("public", "pts", "a = 1 OR b = 2")),
            r#"SELECT count(*) FILTER (WHERE (a = 1 OR b = 2)), count(*) FROM "public"."pts""#
        );
        assert_eq!(
            count_sql(&target("public", "pts", " ")),
            r#"SELECT count(*), count(*) FROM "public"."pts""#
        );
    }

    #[test]
    fn identifiers_are_quoted() {
        let sql = check_sql(&target("My\"S", "Pts", "a = 1"));
        assert!(sql.contains(r#""My""S"."Pts""#), "{sql}");
    }

    #[test]
    fn sqlstates_are_classified() {
        for code in ["42703", "42601", "42P01", "22P02"] {
            assert_eq!(
                classify(Some(code), "m".into()),
                FilterCheck::Invalid("m".into()),
                "{code}"
            );
        }
        for code in [Some("57014"), Some("08006"), Some("53300"), None] {
            assert_eq!(
                classify(code, "m".into()),
                FilterCheck::Unchecked("m".into()),
                "{code:?}"
            );
        }
    }

    // Neither touches the registry, which isn't set up in tests.
    #[tokio::test]
    async fn blank_and_rejected_filters_need_no_database() {
        assert_eq!(
            check_filter(&target("public", "pts", "  ")).await,
            FilterCheck::Valid
        );
        assert!(matches!(
            check_filter(&target("public", "pts", "1=1")).await,
            FilterCheck::Invalid(_)
        ));
        assert!(matches!(
            count_matching(&target("public", "pts", "1=1")).await,
            Err(FilterCheck::Invalid(_))
        ));
    }

    #[test]
    fn only_an_invalid_filter_blocks_saving() {
        let mut res = Response::new();
        assert!(allow_saving(FilterCheck::Valid, &mut res).is_ok());
        assert!(!res.headers().contains_key("x-filter-check"));

        let rejected = allow_saving(FilterCheck::Invalid("reason".into()), &mut res);
        assert!(matches!(rejected, Err(AppError::InvalidInput(m)) if m == "reason"));

        assert!(allow_saving(FilterCheck::Unchecked("down".into()), &mut res).is_ok());
        assert_eq!(res.headers()["x-filter-check"], "skipped");
    }
}
