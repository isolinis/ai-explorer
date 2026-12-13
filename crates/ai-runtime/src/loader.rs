use anyhow::{Result, anyhow};
use engine_net::{build_http_client, extract_origin, fetch_page};
use engine_parser::extract_stylesheet_urls;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

const MAX_EXTERNAL_STYLESHEETS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedPage {
    pub url: String,
    pub origin: String,
    pub html: String,
    #[serde(default)]
    pub stylesheets: Vec<String>,
}

pub trait PageLoader {
    fn load(&self, target: &str) -> impl Future<Output = Result<LoadedPage>> + Send;
}

/// Normaliza la entrada de barra de direcciones al estilo de Chrome/Edge:
/// preserva URLs `http(s)://` y archivos locales existentes, y prefija `https://`
/// (o `http://` para `localhost`) a dominios desnudos como `example.com`.
pub fn normalize_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || Path::new(trimmed).exists()
    {
        return trimmed.to_string();
    }

    if trimmed.contains(char::is_whitespace) || trimmed.contains('\\') {
        return trimmed.to_string();
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "localhost"
        || lower.starts_with("localhost:")
        || lower.starts_with("localhost/")
        || lower.starts_with("127.0.0.1")
    {
        return format!("http://{trimmed}");
    }

    let host_part = trimmed.split('/').next().unwrap_or(trimmed);
    let looks_like_local_html = lower.ends_with(".html")
        || lower.ends_with(".htm")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../");

    if !looks_like_local_html && host_part.contains('.') {
        return format!("https://{trimmed}");
    }

    trimmed.to_string()
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultPageLoader;

impl PageLoader for DefaultPageLoader {
    async fn load(&self, target: &str) -> Result<LoadedPage> {
        let normalized = normalize_target(target);
        if normalized.starts_with("http://") || normalized.starts_with("https://") {
            let page = fetch_page(&normalized).await?;
            let css_urls = extract_stylesheet_urls(&page.html, &page.url);
            let stylesheets = fetch_external_stylesheets(&css_urls, None).await;
            Ok(LoadedPage {
                url: page.url,
                origin: page.origin,
                html: page.html,
                stylesheets,
            })
        } else {
            let raw_bytes = fs::read(&normalized)
                .map_err(|err| anyhow!("failed to read local fixture '{normalized}': {err}"))?;
            let html = decode_local_html(raw_bytes);
            let base_dir = Path::new(&normalized).parent();
            let css_urls = extract_stylesheet_urls(&html, "file://local-fixture");
            let stylesheets = fetch_external_stylesheets(&css_urls, base_dir).await;
            Ok(LoadedPage {
                url: normalized,
                origin: "file://local-fixture".to_string(),
                html,
                stylesheets,
            })
        }
    }
}

fn decode_local_html(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(utf8) => utf8,
        Err(err) => err.into_bytes().into_iter().map(char::from).collect(),
    }
}

async fn fetch_external_stylesheets(urls: &[String], local_base_dir: Option<&Path>) -> Vec<String> {
    if urls.is_empty() {
        return Vec::new();
    }

    let client = build_http_client().ok();
    let mut out = Vec::new();

    for css_url in urls.iter().take(MAX_EXTERNAL_STYLESHEETS) {
        if css_url.starts_with("http://") || css_url.starts_with("https://") {
            if let Some(http) = &client
                && let Ok(resp) = http
                    .get(css_url)
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                && resp.status().is_success()
                && let Ok(text) = resp.text().await
            {
                out.push(text);
            }
        } else if let Some(dir) = local_base_dir {
            let candidate = dir.join(css_url);
            if let Ok(text) = fs::read_to_string(candidate) {
                out.push(text);
            }
        }
    }

    out
}

#[derive(Debug, Default, Clone)]
pub struct MemoryPageLoader {
    pages: HashMap<String, LoadedPage>,
}

impl MemoryPageLoader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, url: impl Into<String>, html: impl Into<String>) -> &mut Self {
        let url = url.into();
        let origin = extract_origin(&url);
        self.pages.insert(
            url.clone(),
            LoadedPage {
                url,
                origin,
                html: html.into(),
                stylesheets: Vec::new(),
            },
        );
        self
    }

    pub fn insert_page(&mut self, page: LoadedPage) -> &mut Self {
        self.pages.insert(page.url.clone(), page);
        self
    }
}

impl PageLoader for MemoryPageLoader {
    async fn load(&self, target: &str) -> Result<LoadedPage> {
        self.pages
            .get(target)
            .cloned()
            .ok_or_else(|| anyhow!("page '{target}' not found in MemoryPageLoader"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_target_prefixes_bare_domains_and_preserves_urls_and_local_paths() {
        assert_eq!(
            normalize_target("https://example.com"),
            "https://example.com"
        );
        assert_eq!(normalize_target("example.com"), "https://example.com");
        assert_eq!(
            normalize_target("news.ycombinator.com/news"),
            "https://news.ycombinator.com/news"
        );
        assert_eq!(
            normalize_target("localhost:8080/app"),
            "http://localhost:8080/app"
        );
        assert_eq!(
            normalize_target("tests/fixtures/missing.html"),
            "tests/fixtures/missing.html"
        );
    }
}
