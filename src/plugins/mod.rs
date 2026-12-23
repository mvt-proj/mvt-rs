use mlua::prelude::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::error::{AppError, AppResult};
use crate::filters::and_clauses;

/// Parsed `-- @key value` annotations from the top of a Lua plugin file.
#[derive(Debug, Clone, Default)]
pub struct PluginDoc {
    pub name: Option<String>,
    pub description: Option<String>,
    pub author: Option<String>,
    pub version: Option<String>,
}

/// Public metadata about a loaded plugin, used by the admin UI.
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub key: String,
    pub source: String,
    pub doc: PluginDoc,
    /// Current enabled/disabled state, filled in by `list_plugins_with_status`.
    pub enabled: bool,
}

fn parse_doc(source: &str) -> PluginDoc {
    let mut doc = PluginDoc::default();
    for line in source.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("--") {
            break;
        }
        let content = trimmed.trim_start_matches('-').trim();
        if let Some(v) = content.strip_prefix("@name") {
            doc.name = Some(v.trim().to_string());
        } else if let Some(v) = content.strip_prefix("@description") {
            doc.description = Some(v.trim().to_string());
        } else if let Some(v) = content.strip_prefix("@author") {
            doc.author = Some(v.trim().to_string());
        } else if let Some(v) = content.strip_prefix("@version") {
            doc.version = Some(v.trim().to_string());
        }
    }
    doc
}

/// Context passed to every Lua hook.
pub struct PluginContext {
    pub layer: String,
    pub category: String,
    pub z: u32,
    pub x: u32,
    pub y: u32,
    pub user: Option<String>,
    pub groups: Option<Vec<String>>,
}

/// Holds one Lua VM per plugin file.
///
/// File naming convention:
///   `{category}.lua`            → category-level plugin (applies to all layers in the category)
///   `{category}_{layer}.lua`    → layer-level plugin (applies to one specific layer)
///
/// When both exist for a given request, both `filter()` functions run and
/// their WHERE clauses are combined with AND.
pub struct LuaPluginRegistry {
    /// `Err` holds why a script failed to load. It still counts as a plugin,
    /// so its layers stay blocked instead of being served unfiltered.
    plugins: HashMap<String, Result<Mutex<Lua>, String>>,
    info: Vec<PluginInfo>,
    /// In-memory enabled/disabled state per plugin key, independent of the
    /// loaded Lua VMs so toggling doesn't require reloading anything. A key
    /// absent from this map is treated as enabled (default-on).
    enabled: RwLock<HashMap<String, bool>>,
}

impl std::fmt::Debug for LuaPluginRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuaPluginRegistry")
            .field("plugins", &self.plugins.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl LuaPluginRegistry {
    pub fn list_plugins(&self) -> &[PluginInfo] {
        &self.info
    }

    /// Clones the loaded plugin list with each entry's `enabled` field
    /// refreshed to the current in-memory state. Used by the admin UI.
    pub fn list_plugins_with_status(&self) -> Vec<PluginInfo> {
        self.info
            .iter()
            .cloned()
            .map(|mut p| {
                p.enabled = self.is_plugin_enabled(&p.key);
                p
            })
            .collect()
    }

    /// A key absent from the map is enabled by default.
    pub fn is_plugin_enabled(&self, key: &str) -> bool {
        self.enabled
            .read()
            .unwrap()
            .get(key)
            .copied()
            .unwrap_or(true)
    }

    pub fn set_plugin_enabled(&self, key: &str, enabled: bool) {
        self.enabled
            .write()
            .unwrap()
            .insert(key.to_string(), enabled);
    }

    /// Replaces the whole in-memory enabled/disabled map, e.g. right after
    /// loading persisted state from the config DB at startup.
    pub fn apply_enabled_state(&self, state: HashMap<String, bool>) {
        *self.enabled.write().unwrap() = state;
    }
}

impl LuaPluginRegistry {
    /// Scans `plugins_dir` at startup and loads every `.lua` file found.
    /// Missing or unreadable directory is silently ignored (no plugins active).
    pub fn new(plugins_dir: &str) -> Self {
        let mut plugins = HashMap::new();
        let mut plugin_list: Vec<PluginInfo> = Vec::new();
        let dir = Path::new(plugins_dir);

        if !dir.exists() {
            info!(
                "Plugins directory '{}' not found — no plugins loaded",
                plugins_dir
            );
            return Self {
                plugins,
                info: plugin_list,
                enabled: RwLock::new(HashMap::new()),
            };
        }

        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                warn!("Cannot read plugins directory '{}': {}", plugins_dir, e);
                return Self {
                    plugins,
                    info: plugin_list,
                    enabled: RwLock::new(HashMap::new()),
                };
            }
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("lua") {
                continue;
            }

            let key = match path.file_stem().and_then(|s| s.to_str()) {
                Some(s) => s.to_string(),
                None => continue,
            };

            let (source, loaded) = match std::fs::read_to_string(&path) {
                Ok(source) => {
                    let loaded = Self::load_plugin(&key, &source).map_err(|e| e.to_string());
                    (source, loaded)
                }
                Err(e) => (String::new(), Err(e.to_string())),
            };
            match &loaded {
                Ok(_) => info!("Loaded Lua plugin: '{}' ({:?})", key, path),
                Err(e) => tracing::error!(
                    "Failed to load plugin '{key}': {e}. Its layers are blocked until it is fixed or disabled"
                ),
            }
            plugin_list.push(PluginInfo {
                key: key.clone(),
                doc: parse_doc(&source),
                source,
                enabled: true,
            });
            plugins.insert(key, loaded.map(Mutex::new));
        }

        plugin_list.sort_by(|a, b| a.key.cmp(&b.key));
        Self {
            plugins,
            info: plugin_list,
            enabled: RwLock::new(HashMap::new()),
        }
    }

    fn load_plugin(key: &str, script: &str) -> LuaResult<Lua> {
        let lua = Lua::new();

        // Expose log(msg) so scripts can write to the server's tracing log.
        let k = key.to_string();
        let log_fn = lua.create_function(move |_, msg: String| {
            info!(target: "mvt_server::plugins", plugin = %k, "{}", msg);
            Ok(())
        })?;
        lua.globals().set("log", log_fn)?;

        lua.load(script).exec()?;
        Ok(lua)
    }

    /// Returns true if a category-level or layer-level plugin exists for this
    /// layer and is currently enabled. A disabled plugin counts as absent.
    pub fn has_plugin(&self, layer_key: &str, category: &str) -> bool {
        (self.plugins.contains_key(layer_key) && self.is_plugin_enabled(layer_key))
            || (self.plugins.contains_key(category) && self.is_plugin_enabled(category))
    }

    /// Calls `filter(ctx)` on the category plugin and/or the layer plugin.
    /// Returns the combined WHERE clause (ANDed), or `None` if no plugin exists.
    /// A plugin that can't answer is an error: its filter may be what restricts
    /// the data, so the tile must not be served without it.
    pub async fn call_filter(
        &self,
        layer_key: &str,
        category: &str,
        ctx: &PluginContext,
    ) -> AppResult<Option<String>> {
        let cat_result = self.call_single_filter(category, ctx).await?;
        let layer_result = self.call_single_filter(layer_key, ctx).await?;

        // None + None → no plugin active
        if cat_result.is_none() && layer_result.is_none() {
            return Ok(None);
        }

        let clauses: Vec<String> = [cat_result, layer_result]
            .into_iter()
            .flatten()
            .filter(|clause| !clause.is_empty())
            .collect();

        Ok(Some(match clauses.as_slice() {
            [single] => single.clone(),
            many => and_clauses(&many.iter().map(String::as_str).collect::<Vec<_>>()),
        }))
    }

    async fn call_single_filter(
        &self,
        key: &str,
        ctx: &PluginContext,
    ) -> AppResult<Option<String>> {
        let Some(plugin) = self.plugins.get(key) else {
            return Ok(None);
        };
        if !self.is_plugin_enabled(key) {
            return Ok(None);
        }
        let lua_mutex = plugin
            .as_ref()
            .map_err(|e| AppError::PluginError(format!("'{key}' failed to load: {e}")))?;
        let lua = lua_mutex.lock().await;

        let result = (|| -> LuaResult<String> {
            let filter_fn: LuaFunction = lua.globals().get("filter")?;
            let lua_ctx = lua.create_table()?;
            lua_ctx.set("layer", ctx.layer.as_str())?;
            lua_ctx.set("category", ctx.category.as_str())?;
            lua_ctx.set("z", ctx.z)?;
            lua_ctx.set("x", ctx.x)?;
            lua_ctx.set("y", ctx.y)?;
            lua_ctx.set("user", ctx.user.as_deref())?;
            let lua_groups = lua.create_table()?;
            for (i, g) in ctx.groups.iter().flatten().enumerate() {
                lua_groups.set(i + 1, g.as_str())?;
            }
            lua_ctx.set("groups", lua_groups)?;
            filter_fn.call(lua_ctx)
        })();

        result
            .map(Some)
            .map_err(|e| AppError::PluginError(format!("'{key}' filter() failed: {e}")))
    }

    /// Builds a registry directly from a map of key → script source.
    /// Only used in tests to avoid filesystem dependency.
    #[cfg(test)]
    fn from_scripts(scripts: &[(&str, &str)]) -> Self {
        let mut plugins = HashMap::new();
        let mut info = Vec::new();
        for (key, script) in scripts {
            let loaded = Self::load_plugin(key, script).map_err(|e| e.to_string());
            plugins.insert(key.to_string(), loaded.map(Mutex::new));
            info.push(PluginInfo {
                key: key.to_string(),
                source: script.to_string(),
                doc: parse_doc(script),
                enabled: true,
            });
        }
        Self {
            plugins,
            info,
            enabled: RwLock::new(HashMap::new()),
        }
    }
}

// ============================================================================
// TESTS
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(layer: &str, category: &str, z: u32) -> PluginContext {
        PluginContext {
            layer: layer.to_string(),
            category: category.to_string(),
            z,
            x: 0,
            y: 0,
            user: None,
            groups: None,
        }
    }

    // --- has_plugin ----------------------------------------------------------

    #[test]
    fn has_plugin_returns_false_when_no_plugin_exists() {
        let registry = LuaPluginRegistry::from_scripts(&[]);
        assert!(!registry.has_plugin("mycat_mylayer", "mycat"));
    }

    #[test]
    fn has_plugin_returns_true_for_layer_plugin() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return '' end",
        )]);
        assert!(registry.has_plugin("mycat_mylayer", "mycat"));
    }

    #[test]
    fn has_plugin_returns_true_for_category_plugin() {
        let registry =
            LuaPluginRegistry::from_scripts(&[("mycat", "function filter(ctx) return '' end")]);
        assert!(registry.has_plugin("mycat_mylayer", "mycat"));
    }

    // --- call_filter: no plugin ----------------------------------------------

    #[tokio::test]
    async fn call_filter_returns_none_when_no_plugin() {
        let registry = LuaPluginRegistry::from_scripts(&[]);
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert!(result.is_none());
    }

    // --- call_filter: layer plugin only --------------------------------------

    #[tokio::test]
    async fn layer_plugin_returns_empty_string() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return '' end",
        )]);
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some(String::new()));
    }

    #[tokio::test]
    async fn layer_plugin_returns_where_clause() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return \"population > 1000\" end",
        )]);
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some("population > 1000".to_string()));
    }

    #[tokio::test]
    async fn layer_plugin_uses_zoom_in_logic() {
        let script = r#"
            function filter(ctx)
                if ctx.z < 10 then
                    return "area > 5000"
                end
                return ""
            end
        "#;
        let registry = LuaPluginRegistry::from_scripts(&[("mycat_mylayer", script)]);

        let low_zoom = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 8))
            .await
            .unwrap();
        assert_eq!(low_zoom, Some("area > 5000".to_string()));

        let high_zoom = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 14))
            .await
            .unwrap();
        assert_eq!(high_zoom, Some(String::new()));
    }

    #[tokio::test]
    async fn layer_plugin_receives_correct_context_fields() {
        let script = r#"
            function filter(ctx)
                return ctx.category .. "_" .. ctx.layer .. "_" .. ctx.z
            end
        "#;
        let registry = LuaPluginRegistry::from_scripts(&[("pub_roads", script)]);
        let result = registry
            .call_filter("pub_roads", "pub", &ctx("roads", "pub", 12))
            .await
            .unwrap();
        assert_eq!(result, Some("pub_roads_12".to_string()));
    }

    // --- call_filter: category plugin only -----------------------------------

    #[tokio::test]
    async fn category_plugin_applies_to_any_layer_in_category() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat",
            "function filter(ctx) return \"active = true\" end",
        )]);

        let r1 = registry
            .call_filter("mycat_layer1", "mycat", &ctx("layer1", "mycat", 10))
            .await
            .unwrap();
        let r2 = registry
            .call_filter("mycat_layer2", "mycat", &ctx("layer2", "mycat", 10))
            .await
            .unwrap();

        assert_eq!(r1, Some("active = true".to_string()));
        assert_eq!(r2, Some("active = true".to_string()));
    }

    #[tokio::test]
    async fn category_plugin_does_not_apply_to_other_category() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat",
            "function filter(ctx) return \"active = true\" end",
        )]);
        let result = registry
            .call_filter("othercat_layer", "othercat", &ctx("layer", "othercat", 10))
            .await
            .unwrap();
        assert!(result.is_none());
    }

    // --- call_filter: both plugins -------------------------------------------

    #[tokio::test]
    async fn category_and_layer_clauses_are_combined_with_and() {
        let registry = LuaPluginRegistry::from_scripts(&[
            ("mycat", "function filter(ctx) return \"active = true\" end"),
            (
                "mycat_roads",
                "function filter(ctx) return \"type = 'primary'\" end",
            ),
        ]);
        let result = registry
            .call_filter("mycat_roads", "mycat", &ctx("roads", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(
            result,
            Some("(active = true) AND (type = 'primary')".to_string())
        );
    }

    #[tokio::test]
    async fn combined_result_skips_empty_clauses() {
        let registry = LuaPluginRegistry::from_scripts(&[
            ("mycat", "function filter(ctx) return \"\" end"),
            (
                "mycat_roads",
                "function filter(ctx) return \"type = 'primary'\" end",
            ),
        ]);
        let result = registry
            .call_filter("mycat_roads", "mycat", &ctx("roads", "mycat", 10))
            .await
            .unwrap();
        // category returns "", layer returns clause → only the clause, no leading AND
        assert_eq!(result, Some("type = 'primary'".to_string()));
    }

    #[tokio::test]
    async fn both_plugins_return_empty_gives_some_empty_string() {
        // Some("") != None: plugin exists (cache bypass) but no WHERE added
        let registry = LuaPluginRegistry::from_scripts(&[
            ("mycat", "function filter(ctx) return \"\" end"),
            ("mycat_roads", "function filter(ctx) return \"\" end"),
        ]);
        let result = registry
            .call_filter("mycat_roads", "mycat", &ctx("roads", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some(String::new()));
    }

    // --- time / blocking filter ----------------------------------------------

    #[tokio::test]
    async fn filter_can_return_always_false_condition() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return \"1=0\" end",
        )]);
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some("1=0".to_string()));
    }

    // --- error handling ------------------------------------------------------

    #[test]
    fn invalid_lua_syntax_is_rejected_at_load() {
        let result = LuaPluginRegistry::load_plugin("bad", "this is not lua @@@@");
        assert!(result.is_err());
    }

    // A filter may be what restricts the data, so a plugin that can't answer
    // must stop the tile instead of letting it through unfiltered.
    #[tokio::test]
    async fn a_plugin_that_cannot_produce_a_filter_is_an_error() {
        for (case, script) in [
            ("runtime error", "function filter(ctx) error('boom') end"),
            ("no filter()", "-- no filter function defined"),
            ("nil result", "function filter(ctx) end"),
            ("syntax error", "function filter(ctx"),
        ] {
            let registry = LuaPluginRegistry::from_scripts(&[
                ("mycat", script),
                ("mycat_mylayer", "function filter(ctx) return 'a = 1' end"),
            ]);
            assert!(registry.has_plugin("mycat_other", "mycat"), "{case}");
            let result = registry
                .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
                .await;
            assert!(matches!(result, Err(AppError::PluginError(_))), "{case}");
        }
    }

    #[tokio::test]
    async fn a_broken_plugin_can_be_switched_off_from_the_admin() {
        let registry = LuaPluginRegistry::from_scripts(&[("mycat_mylayer", "function filter(ctx")]);
        assert_eq!(registry.list_plugins()[0].key, "mycat_mylayer");
        registry.set_plugin_enabled("mycat_mylayer", false);
        assert!(!registry.has_plugin("mycat_mylayer", "mycat"));
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await;
        assert!(matches!(result, Ok(None)));
    }

    // --- ctx.user / ctx.groups -----------------------------------------------

    fn ctx_with_user(layer: &str, category: &str, user: &str, groups: &[&str]) -> PluginContext {
        PluginContext {
            layer: layer.to_string(),
            category: category.to_string(),
            z: 10,
            x: 0,
            y: 0,
            user: Some(user.to_string()),
            groups: Some(groups.iter().map(|s| s.to_string()).collect()),
        }
    }

    #[tokio::test]
    async fn filter_receives_user_as_string() {
        let script = r#"
            function filter(ctx)
                return ctx.user
            end
        "#;
        let registry = LuaPluginRegistry::from_scripts(&[("mycat_mylayer", script)]);
        let result = registry
            .call_filter(
                "mycat_mylayer",
                "mycat",
                &ctx_with_user("mylayer", "mycat", "alice", &[]),
            )
            .await
            .unwrap();
        assert_eq!(result, Some("alice".to_string()));
    }

    #[tokio::test]
    async fn filter_receives_nil_user_when_unauthenticated() {
        let script = r#"
            function filter(ctx)
                if ctx.user == nil then
                    return "1=0"
                end
                return ""
            end
        "#;
        let registry = LuaPluginRegistry::from_scripts(&[("mycat_mylayer", script)]);
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some("1=0".to_string()));
    }

    #[tokio::test]
    async fn filter_receives_groups_as_table() {
        let script = r#"
            function filter(ctx)
                for _, g in ipairs(ctx.groups) do
                    if g == "premium" then
                        return ""
                    end
                end
                return "public = true"
            end
        "#;
        let registry = LuaPluginRegistry::from_scripts(&[("mycat_mylayer", script)]);

        let premium = registry
            .call_filter(
                "mycat_mylayer",
                "mycat",
                &ctx_with_user("mylayer", "mycat", "alice", &["viewer", "premium"]),
            )
            .await
            .unwrap();
        assert_eq!(premium, Some(String::new()));

        let regular = registry
            .call_filter(
                "mycat_mylayer",
                "mycat",
                &ctx_with_user("mylayer", "mycat", "bob", &["viewer"]),
            )
            .await
            .unwrap();
        assert_eq!(regular, Some("public = true".to_string()));
    }

    #[tokio::test]
    async fn filter_receives_empty_groups_table_when_unauthenticated() {
        let script = r#"
            function filter(ctx)
                return tostring(#ctx.groups)
            end
        "#;
        let registry = LuaPluginRegistry::from_scripts(&[("mycat_mylayer", script)]);
        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some("0".to_string()));
    }

    // --- enabled / disabled state ---------------------------------------------

    #[test]
    fn is_plugin_enabled_defaults_to_true_for_unknown_key() {
        let registry = LuaPluginRegistry::from_scripts(&[]);
        assert!(registry.is_plugin_enabled("mycat_mylayer"));
    }

    #[test]
    fn set_plugin_enabled_updates_state_immediately() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return '' end",
        )]);
        registry.set_plugin_enabled("mycat_mylayer", false);
        assert!(!registry.is_plugin_enabled("mycat_mylayer"));

        registry.set_plugin_enabled("mycat_mylayer", true);
        assert!(registry.is_plugin_enabled("mycat_mylayer"));
    }

    #[test]
    fn has_plugin_returns_false_when_layer_plugin_disabled() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return '' end",
        )]);
        registry.set_plugin_enabled("mycat_mylayer", false);
        assert!(!registry.has_plugin("mycat_mylayer", "mycat"));
    }

    #[test]
    fn has_plugin_still_true_when_category_plugin_enabled_and_layer_disabled() {
        let registry = LuaPluginRegistry::from_scripts(&[
            ("mycat", "function filter(ctx) return '' end"),
            ("mycat_mylayer", "function filter(ctx) return '' end"),
        ]);
        registry.set_plugin_enabled("mycat_mylayer", false);
        assert!(registry.has_plugin("mycat_mylayer", "mycat"));
    }

    #[tokio::test]
    async fn call_filter_skips_disabled_layer_plugin() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return \"population > 1000\" end",
        )]);
        registry.set_plugin_enabled("mycat_mylayer", false);

        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn call_filter_still_applies_enabled_category_plugin_when_layer_plugin_disabled() {
        let registry = LuaPluginRegistry::from_scripts(&[
            ("mycat", "function filter(ctx) return \"active = true\" end"),
            (
                "mycat_mylayer",
                "function filter(ctx) return \"type = 'primary'\" end",
            ),
        ]);
        registry.set_plugin_enabled("mycat_mylayer", false);

        let result = registry
            .call_filter("mycat_mylayer", "mycat", &ctx("mylayer", "mycat", 10))
            .await
            .unwrap();
        assert_eq!(result, Some("active = true".to_string()));
    }

    #[test]
    fn apply_enabled_state_replaces_in_memory_map() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return '' end",
        )]);
        let mut state = HashMap::new();
        state.insert("mycat_mylayer".to_string(), false);
        registry.apply_enabled_state(state);

        assert!(!registry.is_plugin_enabled("mycat_mylayer"));
    }

    #[test]
    fn list_plugins_with_status_reflects_disabled_state() {
        let registry = LuaPluginRegistry::from_scripts(&[(
            "mycat_mylayer",
            "function filter(ctx) return '' end",
        )]);
        registry.set_plugin_enabled("mycat_mylayer", false);

        let listed = registry.list_plugins_with_status();
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].enabled);
    }
}
