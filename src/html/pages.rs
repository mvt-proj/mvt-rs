use super::utils::{BaseTemplateData, make_base};
use crate::error::AppResult;
use crate::models::{catalog::Layer, category::Category, styles::Style};
use crate::{get_catalog, get_categories, get_styles_cache};
use askama::Template;
use salvo::prelude::*;
use std::collections::HashSet;

#[derive(Debug, Default, PartialEq, Eq)]
struct HomeCounts {
    layers: usize,
    unpublished: usize,
    categories: usize,
    styles: usize,
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    base: BaseTemplateData,
    counts: HomeCounts,
}

#[derive(Template)]
#[template(path = "about.html")]
struct AboutTemplate {
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    base: BaseTemplateData,
}

#[derive(Template)]
#[template(path = "changepassword.html")]
struct ChangePasswordTemplate {
    base: BaseTemplateData,
}

/// Figures for the home page. The page is public, so visitors only get what
/// they could see anyway: published layers, and categories that contain a
/// published layer or a style (styles have no published flag).
fn home_counts(
    layers: &[Layer],
    categories: &[Category],
    styles: &[Style],
    is_admin: bool,
) -> HomeCounts {
    let published = layers.iter().filter(|l| l.published).count();
    if is_admin {
        return HomeCounts {
            layers: layers.len(),
            unpublished: layers.len() - published,
            categories: categories.len(),
            styles: styles.len(),
        };
    }

    let visible_categories: HashSet<&str> = layers
        .iter()
        .filter(|l| l.published)
        .map(|l| l.category.id.as_str())
        .chain(styles.iter().map(|s| s.category.id.as_str()))
        .collect();
    HomeCounts {
        layers: published,
        unpublished: 0,
        categories: categories
            .iter()
            .filter(|c| visible_categories.contains(c.id.as_str()))
            .count(),
        styles: styles.len(),
    }
}

#[handler]
pub async fn index(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let counts = {
        // Same order as `Category::update_category` (categories, catalog,
        // styles): any other order can deadlock against a category edit.
        let categories = get_categories().await.read().await;
        let catalog = get_catalog().await.read().await;
        let styles = get_styles_cache().await.read().await;
        home_counts(&catalog.layers, &categories, &styles, base.is_admin)
    };
    let template = IndexTemplate { base, counts };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn about(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    let template = AboutTemplate { base };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn login(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    if base.is_auth {
        res.render(Redirect::other("/"));
        return Ok(());
    }

    let template = LoginTemplate { base };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[handler]
pub async fn change_password(res: &mut Response, depot: &mut Depot) -> AppResult<()> {
    let (base, _) = make_base(depot).await;
    if !base.is_auth {
        res.render(Redirect::other("/login"));
        return Ok(());
    }

    let template = ChangePasswordTemplate { base };
    res.render(Text::Html(template.render()?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;
    use crate::models::catalog::tests::test_layer;

    const LOCALES: [&str; 6] = ["en-US", "es-AR", "es-ES", "fr-FR", "it-IT", "pt-BR"];

    fn base(lang: &str, is_admin: bool) -> BaseTemplateData {
        BaseTemplateData {
            is_auth: is_admin,
            is_admin,
            translate: I18n::new().get_all_translations(lang),
            version: "0.0.0-test",
        }
    }

    fn category(id: &str) -> Category {
        Category {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
        }
    }

    fn layer(category_id: &str, published: bool) -> Layer {
        Layer {
            category: category(category_id),
            published,
            ..test_layer()
        }
    }

    /// Categories: a (published layer), b (unpublished layer), c (style), d (empty).
    fn counts(is_admin: bool) -> HomeCounts {
        let style = Style {
            id: "style-1".to_string(),
            name: "base".to_string(),
            category: category("c"),
            description: String::new(),
            style: "{}".to_string(),
        };
        home_counts(
            &[layer("a", true), layer("b", false)],
            &[category("a"), category("b"), category("c"), category("d")],
            &[style],
            is_admin,
        )
    }

    #[test]
    fn home_counts_for_visitors_only_includes_visible_content() {
        assert_eq!(
            counts(false),
            HomeCounts {
                layers: 1,
                unpublished: 0,
                categories: 2,
                styles: 1
            }
        );
    }

    #[test]
    fn home_counts_for_admins_includes_everything() {
        assert_eq!(
            counts(true),
            HomeCounts {
                layers: 2,
                unpublished: 1,
                categories: 4,
                styles: 1
            }
        );
    }

    #[test]
    fn home_hides_admin_data_from_visitors() {
        let render = |is_admin| {
            IndexTemplate {
                base: base("en-US", is_admin),
                counts: HomeCounts {
                    unpublished: 1,
                    ..Default::default()
                },
            }
            .render()
            .unwrap()
        };
        for text in ["/admin/health/layers", "1 unpublished"] {
            assert!(render(true).contains(text), "admin home lacks {text}");
            assert!(!render(false).contains(text), "public home shows {text}");
        }
    }

    // Only administrators have a categories page: visitors go to the catalog,
    // which is sorted by category.
    #[test]
    fn home_figures_link_to_their_pages() {
        let links = |is_admin| -> Vec<String> {
            let html = IndexTemplate {
                base: base("en-US", is_admin),
                counts: HomeCounts::default(),
            }
            .render()
            .unwrap();
            html.split(r#"<a class="home-count" href=""#)
                .skip(1)
                .map(|rest| rest.split('"').next().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            links(true),
            ["/admin/catalog", "/admin/categories", "/admin/styles"]
        );
        assert_eq!(links(false), ["/catalog", "/catalog", "/styles"]);
    }

    #[test]
    fn home_and_about_render_in_every_locale() {
        for lang in LOCALES {
            IndexTemplate {
                base: base(lang, true),
                counts: HomeCounts {
                    unpublished: 1,
                    ..Default::default()
                },
            }
            .render()
            .unwrap();
            AboutTemplate {
                base: base(lang, true),
            }
            .render()
            .unwrap();
        }
    }

    #[test]
    fn about_keeps_the_six_features() {
        let base = base("en-US", false);
        let features: Vec<String> = (1..=6)
            .map(|n| base.translate[&format!("feature-{n}")].clone())
            .collect();
        let html = AboutTemplate { base }.render().unwrap();
        for feature in features {
            assert!(html.contains(&feature), "missing feature {feature}");
        }
        assert!(html.contains("Version 0.0.0-test"));
    }
}
