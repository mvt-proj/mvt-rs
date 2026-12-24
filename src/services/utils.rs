use regex::Regex;
use salvo::{Depot, Request};
use std::sync::OnceLock;
use time::OffsetDateTime;
use tracing::warn;

use crate::{
    auth::{
        Application, Group, JwtClaims,
        applications::TOKEN_PREFIX,
        last_use,
        models::{Auth, User},
    },
    error::{AppError, AppResult},
    get_auth, get_jwt_secret,
    html::utils::get_session_data,
    models::catalog::Layer,
};

/// A `_labels` sub-layer (ST_PointOnSurface) only makes sense for polygons
/// and lines; a "points" layer is already a single point per feature.
pub fn validate_label_layer(layer: &Layer) -> AppResult<()> {
    if layer.label_layer && layer.geometry == "points" {
        return Err(AppError::RequestParamError(
            "label_layer is not applicable to a \"points\" geometry layer".to_string(),
        ));
    }
    Ok(())
}

fn regex_numeric_comparison() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(?i)\b(\d+)\s*=\s*(\d+)\b").unwrap())
}

fn regex_hex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(?i)0x[0-9a-fA-F]+").unwrap())
}

fn regex_sys_proc() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(?i)\b(sp_|xp_)\w+").unwrap())
}

fn regex_comment() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(--|/\*|\*/)").unwrap())
}

fn regex_string_tautology_candidates() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(?i)(?:OR|AND)\s+'([^']+)'\s*=\s*'([^']+)'").unwrap())
}

const DANGEROUS_KEYWORDS: &[&str] = &[
    "DROP",
    "DELETE",
    "INSERT",
    "UPDATE",
    "ALTER",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
    "UNION",
    "EXEC",
    "EXECUTE",
    "DECLARE",
    "CAST",
    "Char",
    "NCHAR",
    "VARCHAR",
    "NVARCHAR",
    "SUSER_SNAME",
    "SESSION_USER",
    "xp_cmdshell",
];

/// Unquoted column names of a layer's configured field list. A single
/// element may hold a comma-separated list (split and trimmed); several
/// elements are taken verbatim.
pub fn field_list(fields: &[String]) -> Vec<String> {
    if fields.len() == 1 {
        fields[0].split(',').map(|s| s.trim().to_string()).collect()
    } else {
        fields.to_vec()
    }
}

/// Double-quotes a column name for use in tile SQL.
pub fn quote_field(name: &str) -> String {
    format!("\"{name}\"")
}

pub fn convert_fields(fields: &[String]) -> String {
    field_list(fields)
        .iter()
        .map(|field| quote_field(field))
        .collect::<Vec<_>>()
        .join(", ")
}

// fn is_inside_quotes(filter: &str, pos: usize) -> bool {
//     let mut in_single = false;
//     let mut in_double = false;
//     let chars: Vec<char> = filter.chars().collect();
//
//     for i in 0..=pos {
//         if i >= chars.len() { break; }
//         let c = chars[i];
//
//         if c == '\'' && !in_double {
//             if i > 0 && chars[i-1] == '\'' {
//             } else {
//                 in_single = !in_single;
//             }
//         } else if c == '"' && !in_single {
//              in_double = !in_double;
//         }
//     }
//     in_single || in_double
// }

pub fn validate_filter(filter: &str) -> AppResult<()> {
    if filter.trim().is_empty() {
        return Ok(());
    }

    for cap in regex_numeric_comparison().captures_iter(filter) {
        if cap[1] == cap[2] {
            warn!(
                filter,
                "SQL Injection attempt detected: Tautology ({}={})", &cap[1], &cap[2]
            );
            return Err(AppError::SqlInjectionError("Tautology detected".into()));
        }
    }

    if regex_hex().is_match(filter) {
        warn!(filter, "SQL Injection attempt detected: Hex Literal");
        return Err(AppError::SqlInjectionError("Hex literal detected".into()));
    }

    if regex_sys_proc().is_match(filter) {
        warn!(filter, "SQL Injection attempt detected: System Procedure");
        return Err(AppError::SqlInjectionError(
            "System procedure detected".into(),
        ));
    }

    if regex_comment().is_match(filter) {
        warn!(filter, "SQL Injection attempt detected: Comment characters");
        return Err(AppError::SqlInjectionError("SQL comments detected".into()));
    }

    for cap in regex_string_tautology_candidates().captures_iter(filter) {
        if cap[1] == cap[2] {
            warn!(filter, "SQL Injection attempt detected: String Tautology");
            return Err(AppError::SqlInjectionError(
                "String tautology detected".into(),
            ));
        }
    }

    let mut buffer = String::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut depth = 0i32;

    let chars: Vec<char> = filter.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];

        if c == '\'' && !in_double_quote {
            if i + 1 < chars.len() && chars[i + 1] == '\'' {
                i += 1;
            } else {
                in_single_quote = !in_single_quote;
            }
        } else if c == '"' && !in_single_quote {
            if i + 1 < chars.len() && chars[i + 1] == '"' {
                i += 1;
            } else {
                in_double_quote = !in_double_quote;
            }
        }

        if !in_single_quote && !in_double_quote {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            // Closes the parenthesis the filter is wrapped in: the rest would
            // escape the conditions it is joined to.
            if depth < 0 {
                break;
            }
            buffer.push(c);
        } else {
            buffer.push(' ');
        }
        i += 1;
    }

    if in_single_quote || in_double_quote {
        return Err(AppError::SqlInjectionError("Unbalanced quotes".into()));
    }

    if depth != 0 {
        return Err(AppError::SqlInjectionError("Unbalanced parentheses".into()));
    }

    let upper_buffer = buffer.to_uppercase();

    for keyword in DANGEROUS_KEYWORDS {
        if let Some(idx) = upper_buffer.find(keyword) {
            let before = if idx == 0 {
                ' '
            } else {
                upper_buffer.chars().nth(idx - 1).unwrap_or(' ')
            };
            let after_idx = idx + keyword.len();
            let after = if after_idx >= upper_buffer.len() {
                ' '
            } else {
                upper_buffer.chars().nth(after_idx).unwrap_or(' ')
            };

            let is_word_start = !before.is_alphanumeric() && before != '_';
            let is_word_end = !after.is_alphanumeric() && after != '_';

            if is_word_start && is_word_end {
                warn!(filter, keyword, "Dangerous keyword detected");
                return Err(AppError::SqlInjectionError(format!(
                    "Dangerous keyword detected: {}",
                    keyword
                )));
            }
        }
    }

    Ok(())
}

/// Who an `Authorization` header belongs to.
enum Requester<'a> {
    User(&'a User),
    Application(&'a Application),
}

impl Requester<'_> {
    /// Name and group names, as Lua plugins receive them.
    fn identity(&self) -> (Option<String>, Option<Vec<String>>) {
        match self {
            Self::User(user) => (
                Some(user.username.clone()),
                Some(user.groups_as_vec_string()),
            ),
            Self::Application(application) => (
                Some(application.requester_name()),
                Some(application.group_names()),
            ),
        }
    }

    /// Whether a layer restricted to `groups` is visible. Administrators see
    /// every layer; an application is never one.
    fn may_see(&self, groups: &[Group]) -> bool {
        let own = match self {
            Self::User(user) if user.is_admin() => return true,
            Self::User(user) => &user.groups,
            Self::Application(application) => &application.groups,
        };
        own.iter()
            .any(|group| groups.iter().any(|g| g.id == group.id))
    }
}

/// Requester named by an `Authorization` header (application token, JWT or
/// Basic), if valid.
fn requester_from_authorization<'a>(
    auth: &'a Auth,
    authorization: &str,
) -> AppResult<Option<Requester<'a>>> {
    if authorization.is_empty() {
        return Ok(None);
    }
    let Some(token) = authorization.strip_prefix("Bearer ").map(str::trim) else {
        let user = auth.get_user_by_authorization(authorization)?;
        return Ok(user.map(Requester::User));
    };
    if token.starts_with(TOKEN_PREFIX) {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let application = auth.application_by_token(token, now);
        if let Some(application) = application {
            last_use::record(&application.id, now);
        }
        return Ok(application.map(Requester::Application));
    }
    let claims = jsonwebtoken::DecodingKey::from_secret(get_jwt_secret().as_bytes())
        .and_then(|key| {
            jsonwebtoken::decode::<JwtClaims>(token, &key, &jsonwebtoken::Validation::default())
        })
        .ok();
    Ok(claims
        .and_then(|data| auth.get_user_by_id(&data.claims.id))
        .map(Requester::User))
}

fn authorization_header(req: &Request) -> &str {
    req.headers()
        .get("authorization")
        .and_then(|ah| ah.to_str().ok())
        .unwrap_or("")
}

/// Name and group names of whoever makes the request: a user, or an
/// application as `app:<name>`. (None, None) when it is unauthenticated.
pub async fn get_request_user(
    req: &Request,
    depot: &mut salvo::Depot,
) -> (Option<String>, Option<Vec<String>>) {
    {
        let auth = get_auth().await.read().await;
        if let Ok(Some(requester)) = requester_from_authorization(&auth, authorization_header(req))
        {
            return requester.identity();
        }
    }

    let (_, user) = get_session_data(depot).await;
    user.as_ref()
        .map(|user| Requester::User(user).identity())
        .unwrap_or_default()
}

/// Whether the requester may see `layer`: anyone if it has no groups,
/// otherwise its members and admins, however they authenticate.
pub async fn validate_user_groups(
    req: &Request,
    layer: &Layer,
    depot: &mut Depot,
) -> AppResult<bool> {
    let groups = layer.groups.as_deref().unwrap_or_default();
    if groups.is_empty() {
        return Ok(true);
    }
    {
        let auth = get_auth().await.read().await;
        if requester_from_authorization(&auth, authorization_header(req))?
            .is_some_and(|requester| requester.may_see(groups))
        {
            return Ok(true);
        }
    }

    let (_, user) = get_session_data(depot).await;
    Ok(user
        .as_ref()
        .is_some_and(|user| Requester::User(user).may_see(groups)))
}

/// Normalizes an entity name (layer, style, category, group) for use in URLs
/// and cache keys: lowercase, accents transliterated, whitespace runs become
/// `_`, anything outside `[a-z0-9_]` is dropped, repeated `_` collapsed.
/// Errors if nothing valid remains.
pub fn normalize_name(name: &str) -> AppResult<String> {
    let mut result = String::with_capacity(name.len());
    for ch in name.trim().to_lowercase().chars() {
        let mapped = match ch {
            'a'..='z' | '0'..='9' => Some(ch),
            '_' => Some('_'),
            'á' | 'à' | 'ä' | 'â' => Some('a'),
            'é' | 'è' | 'ë' | 'ê' => Some('e'),
            'í' | 'ì' | 'ï' | 'î' => Some('i'),
            'ó' | 'ò' | 'ö' | 'ô' => Some('o'),
            'ú' | 'ù' | 'ü' | 'û' => Some('u'),
            'ñ' => Some('n'),
            c if c.is_whitespace() => Some('_'),
            _ => None,
        };
        if let Some(c) = mapped {
            if c == '_' {
                if !result.is_empty() && !result.ends_with('_') {
                    result.push('_');
                }
            } else {
                result.push(c);
            }
        }
    }
    let result = result.trim_end_matches('_');
    if result.is_empty() {
        return Err(AppError::InvalidInput(format!(
            "name '{name}' contains no valid characters (allowed: a-z, 0-9, _)"
        )));
    }
    Ok(result.to_string())
}

/// Suggests a free name for a copy of `name`: `<name>_copy`, then
/// `<name>_copy_2`, `<name>_copy_3`... Names have no uniqueness constraint in
/// the database and lookups return the first match, so a repeated name would
/// leave the copy unreachable.
pub fn suggest_copy_name(name: &str, taken: &[&str]) -> String {
    let base = format!("{name}_copy");
    let mut candidate = base.clone();
    let mut n = 2;
    while taken.contains(&candidate.as_str()) {
        candidate = format!("{base}_{n}");
        n += 1;
    }
    candidate
}

/// Validates that a style payload is parseable JSON before persisting it.
/// Full MapLibre spec validation happens client-side; this is the server's
/// defense in depth so a broken style can never reach the database (where
/// `Style::to_json()` would silently degrade it to `{}`).
pub fn validate_style_json(style: &str) -> AppResult<()> {
    serde_json::from_str::<serde_json::Value>(style)
        .map(|_| ())
        .map_err(|e| AppError::InvalidInput(format!("style is not valid JSON: {e}")))
}

#[cfg(test)]
mod group_access_tests {
    use super::*;
    use crate::auth::{models::Group, test_support::service_with_session};
    use crate::models::catalog::tests::test_layer;
    use salvo::prelude::*;
    use salvo::test::{ResponseExt, TestClient};

    #[handler]
    async fn allowed(req: &mut Request, depot: &mut Depot, res: &mut Response) {
        let mut layer = test_layer();
        layer.groups = req.query::<String>("group").map(|id| {
            vec![Group {
                name: id.clone(),
                id,
                description: String::new(),
            }]
        });
        let allowed = validate_user_groups(req, &layer, depot).await.unwrap();
        res.render(allowed.to_string());
    }

    async fn can_see(user: Option<&'static str>, group: &str) -> bool {
        let service = service_with_session(user, Router::new().get(allowed));
        TestClient::get(format!("http://127.0.0.1:5800/{group}"))
            .send(&service)
            .await
            .take_string()
            .await
            .unwrap()
            == "true"
    }

    #[tokio::test]
    async fn web_sessions_only_see_the_restricted_layers_of_their_groups() {
        assert!(can_see(Some("viewer"), "?group=users").await);
        assert!(!can_see(Some("viewer"), "?group=secret").await);
        assert!(!can_see(Some("metadata"), "?group=secret").await);
        assert!(!can_see(Some("deleted"), "?group=secret").await);
        assert!(!can_see(None, "?group=secret").await);
    }

    #[tokio::test]
    async fn admins_see_every_layer_and_open_layers_are_for_everyone() {
        assert!(can_see(Some("admin"), "?group=secret").await);
        assert!(can_see(None, "").await);
    }
}
