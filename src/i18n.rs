use accept_language::parse;
use fluent_bundle::FluentResource;
use fluent_bundle::bundle::FluentBundle;
use fluent_syntax::ast;
use include_dir::{Dir, include_dir};
use intl_memoizer::concurrent::IntlLangMemoizer;
use salvo::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::error;
use unic_langid::LanguageIdentifier;

const LOCALES_DIR: Dir = include_dir!("$CARGO_MANIFEST_DIR/locales");
const DEFAULT_LANG: &str = "en-US";
/// Served for `es` and for Spanish regions without their own locale file.
const DEFAULT_SPANISH: &str = "es-ES";

type SafeBundle = FluentBundle<FluentResource, IntlLangMemoizer>;

/// Parse `.ftl` source and collect every top-level Fluent message id.
///
/// Extracted from `I18n::new()`'s loading loop so that other code (in
/// particular the metadata-codelist i18n completeness check, Phase 2.5)
/// can determine "does this key exist in this locale?" using the exact
/// same parse logic production uses, instead of a fragile regex/string
/// scan of the raw `.ftl` text.
pub fn extract_message_keys(ftl_content: &str) -> HashSet<String> {
    let resource = match FluentResource::try_new(ftl_content.to_string()) {
        Ok(res) => res,
        Err((res, _)) => res,
    };

    let mut message_keys = HashSet::new();
    for entry in resource.entries() {
        if let ast::Entry::Message(msg) = entry {
            message_keys.insert(msg.id.name.to_string());
        }
    }
    message_keys
}

#[derive(Clone)]
pub struct I18n {
    bundles: Arc<HashMap<String, (SafeBundle, HashSet<String>)>>,
    fallback_lang: String,
}

impl I18n {
    pub fn new() -> Self {
        let mut bundles = HashMap::new();

        for file in LOCALES_DIR.files() {
            let filename = file
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");

            if !filename.ends_with(".ftl") {
                continue;
            }

            let locale_str = filename.replace(".ftl", "");

            let lang_id: LanguageIdentifier = match locale_str.parse() {
                Ok(id) => id,
                Err(e) => {
                    error!("I18n Error: Invalid locale '{locale_str}': {e}");
                    continue;
                }
            };

            let ftl_content = match file.contents_utf8() {
                Some(c) => c,
                None => {
                    error!("I18n Error: File {filename} is not valid UTF-8.");
                    continue;
                }
            };

            let resource = match FluentResource::try_new(ftl_content.to_string()) {
                Ok(res) => res,
                Err((res, _)) => {
                    error!("I18n Warning: Syntax errors found in {filename}");
                    res
                }
            };

            let message_keys = extract_message_keys(ftl_content);

            let mut bundle = FluentBundle::new_concurrent(vec![lang_id]);
            bundle.set_use_isolating(false);

            if let Err(e) = bundle.add_resource(resource) {
                error!("I18n Error: Failed to add resource {locale_str}: {e:?}");
                continue;
            }

            bundles.insert(locale_str, (bundle, message_keys));
        }

        if !bundles.contains_key(DEFAULT_LANG) {
            error!(
                "I18n CRITICAL: Fallback language '{}' was not loaded.",
                DEFAULT_LANG
            );
        }

        Self {
            bundles: Arc::new(bundles),
            fallback_lang: DEFAULT_LANG.to_string(),
        }
    }

    pub fn resolve_lang(&self, req: &salvo::Request) -> String {
        let requested_langs = req
            .headers()
            .get("Accept-Language")
            .and_then(|h| h.to_str().ok())
            .map(parse)
            .unwrap_or_default();

        for pref in &requested_langs {
            if let Some(exact) = self.bundles.keys().find(|k| k.eq_ignore_ascii_case(pref)) {
                return exact.clone();
            }

            let req_base = pref.split('-').next().unwrap_or(pref);
            if req_base.eq_ignore_ascii_case("es") && self.bundles.contains_key(DEFAULT_SPANISH) {
                return DEFAULT_SPANISH.to_string();
            }
            for available_key in self.bundles.keys() {
                let available_base = available_key.split('-').next().unwrap_or(available_key);
                if req_base.eq_ignore_ascii_case(available_base) {
                    return available_key.clone();
                }
            }
        }
        self.fallback_lang.clone()
    }

    pub fn get_all_translations(&self, lang: &str) -> HashMap<String, String> {
        let target_lang = if self.bundles.contains_key(lang) {
            lang
        } else {
            &self.fallback_lang
        };

        let Some((bundle, message_keys)) = self.bundles.get(target_lang) else {
            return HashMap::new();
        };

        let mut translations = HashMap::new();
        let mut errors = vec![];

        for key in message_keys {
            if let Some(message) = bundle.get_message(key) {
                if let Some(pattern) = message.value() {
                    let translated = bundle.format_pattern(pattern, None, &mut errors);
                    translations.insert(key.to_string(), translated.to_string());
                }
                errors.clear();
            }
        }

        translations
    }
}

#[handler]
pub async fn i18n_middleware(
    req: &mut Request,
    depot: &mut Depot,
    res: &mut Response,
    ctrl: &mut FlowCtrl,
) {
    if let Ok(i18n) = depot.get_typed::<Arc<I18n>>() {
        let lang = i18n.resolve_lang(req);
        let translations = i18n.get_all_translations(&lang);

        depot.insert("translate", translations);
        depot.insert("lang", lang);
    } else {
        error!("I18n Middleware: I18n instance not found in Depot.");
    }

    ctrl.call_next(req, depot, res).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    const LANGS: [&str; 6] = ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"];

    fn templates(dir: &Path, found: &mut Vec<(PathBuf, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                templates(&path, found);
            } else if path.extension().is_some_and(|e| e == "html") {
                let html = std::fs::read_to_string(&path).unwrap();
                found.push((path, html));
            }
        }
    }

    fn all_templates() -> Vec<(PathBuf, String)> {
        let mut found = Vec::new();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
        templates(&root, &mut found);
        assert!(!found.is_empty());
        found
    }

    // Indexing a missing key panics while the page renders.
    #[test]
    fn every_key_used_by_a_template_exists_in_every_language() {
        let i18n = I18n::new();
        for lang in LANGS {
            let texts = i18n.get_all_translations(lang);
            for (path, html) in all_templates() {
                for rest in html.split("translate[\"").skip(1) {
                    let key = rest.split('"').next().unwrap();
                    assert!(texts.contains_key(key), "{lang}: {key} in {path:?}");
                }
            }
        }
    }

    // HTML escaping turns an apostrophe into `&#39;`, which shows as is in a
    // <script> and closes the string in an event attribute: use `|json`.
    #[test]
    fn texts_inside_javascript_are_encoded_as_json() {
        for (path, html) in all_templates() {
            for line in html.lines() {
                let in_js = line.split_once("'{{").is_some_and(|(before, after)| {
                    !before.ends_with('=') && after.contains("translate[")
                });
                assert!(!in_js, "{path:?}: {line}");
            }
        }
    }

    #[test]
    fn language_code_matches_the_file() {
        for lang in LANGS {
            assert_eq!(I18n::new().get_all_translations(lang)["lang-code"], lang);
        }
    }

    // Map order changes between instances, so one instance could pass by luck.
    #[test]
    fn spanish_is_es_es_unless_es_ar_is_requested() {
        for _ in 0..8 {
            let i18n = I18n::new();
            for (header, expected) in [
                ("es", "es-ES"),
                ("es-MX,es;q=0.9,en;q=0.8", "es-ES"),
                ("es-ES", "es-ES"),
                ("es-AR,es;q=0.9", "es-AR"),
                ("es-ar", "es-AR"),
                ("pt", "pt-BR"),
                ("de", "en-US"),
            ] {
                let mut req = Request::new();
                req.headers_mut()
                    .insert("Accept-Language", header.parse().unwrap());
                assert_eq!(i18n.resolve_lang(&req), expected, "{header}");
            }
        }
    }
}
