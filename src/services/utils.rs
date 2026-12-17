use regex::Regex;
use salvo::{Depot, Request};
use std::sync::OnceLock;
use tracing::warn;

use crate::{
    auth::JwtClaims,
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
            buffer.push(c);
        } else {
            buffer.push(' ');
        }
        i += 1;
    }

    if in_single_quote || in_double_quote {
        return Err(AppError::SqlInjectionError("Unbalanced quotes".into()));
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

/// Extracts the authenticated user's username and group names from the request.
/// Returns (None, None) when the request is unauthenticated.
pub async fn get_request_user(
    req: &Request,
    depot: &mut salvo::Depot,
) -> (Option<String>, Option<Vec<String>>) {
    let authorization = req
        .headers()
        .get("authorization")
        .and_then(|ah| ah.to_str().ok())
        .unwrap_or("");

    if authorization.starts_with("Bearer ") {
        let token = authorization.trim_start_matches("Bearer ").trim();
        let jwt_secret = get_jwt_secret();
        if let Ok(key) = jsonwebtoken::DecodingKey::from_secret(jwt_secret.as_bytes())
            && let Ok(data) =
                jsonwebtoken::decode::<JwtClaims>(token, &key, &jsonwebtoken::Validation::default())
        {
            let auth = get_auth().await.read().await;
            if let Some(user) = auth.get_user_by_id(&data.claims.id) {
                return (
                    Some(user.username.clone()),
                    Some(user.groups_as_vec_string()),
                );
            }
        }
    } else if !authorization.is_empty() {
        let auth = get_auth().await.read().await;
        if let Ok(Some(user)) = auth.get_user_by_authorization(authorization) {
            return (
                Some(user.username.clone()),
                Some(user.groups_as_vec_string()),
            );
        }
    }

    let (is_auth, user) = get_session_data(depot).await;
    if is_auth && let Some(user) = user {
        return (
            Some(user.username.clone()),
            Some(user.groups_as_vec_string()),
        );
    }

    (None, None)
}

pub async fn validate_user_groups(
    req: &Request,
    layer: &Layer,
    depot: &mut Depot,
) -> AppResult<bool> {
    let Some(groups) = layer.groups.as_ref() else {
        return Ok(true);
    };
    if groups.is_empty() {
        return Ok(true);
    }

    let authorization = req
        .headers()
        .get("authorization")
        .and_then(|ah| ah.to_str().ok())
        .unwrap_or("");

    let mut has_common_group = false;
    let auth = get_auth().await.read().await;

    if authorization.starts_with("Bearer ") {
        let token = authorization.trim_start_matches("Bearer ").trim();
        let jwt_secret = get_jwt_secret();
        let token_data = jsonwebtoken::DecodingKey::from_secret(jwt_secret.as_bytes())
            .ok()
            .and_then(|key| {
                jsonwebtoken::decode::<JwtClaims>(token, &key, &jsonwebtoken::Validation::default())
                    .ok()
            });

        if let Some(data) = token_data
            && let Some(user) = auth.get_user_by_id(&data.claims.id)
        {
            let user_group_ids: std::collections::HashSet<_> =
                user.groups.iter().map(|g| &g.id).collect();
            has_common_group = groups.iter().any(|g| user_group_ids.contains(&g.id));
        }
    } else if !authorization.is_empty() {
        let user = auth.get_user_by_authorization(authorization)?.cloned();
        if let Some(user) = user {
            let user_group_ids: std::collections::HashSet<_> =
                user.groups.iter().map(|g| &g.id).collect();
            has_common_group = groups.iter().any(|g| user_group_ids.contains(&g.id));
        }
    }

    let (is_auth, _) = get_session_data(depot).await;
    Ok(has_common_group || is_auth)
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
