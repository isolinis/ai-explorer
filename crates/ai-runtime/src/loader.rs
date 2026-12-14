use anyhow::{Result, anyhow};
use engine_net::{build_http_client, extract_origin, fetch_page};
use engine_parser::{extract_meta_refresh, extract_script_urls, extract_stylesheet_urls};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

const MAX_EXTERNAL_STYLESHEETS: usize = 8;
const MAX_EXTERNAL_SCRIPTS: usize = 8;
const MAX_EXTERNAL_SCRIPT_BYTES: usize = 512 * 1024;
const MAX_META_REFRESH_HOPS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedPage {
    pub url: String,
    pub origin: String,
    pub html: String,
    #[serde(default)]
    pub stylesheets: Vec<String>,
    #[serde(default)]
    pub scripts: HashMap<String, String>,
}

pub trait PageLoader {
    fn load(&self, target: &str) -> impl Future<Output = Result<LoadedPage>> + Send;

    fn load_with_options(
        &self,
        target: &str,
        _fetch_scripts: bool,
    ) -> impl Future<Output = Result<LoadedPage>> + Send {
        self.load(target)
    }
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
        self.load_with_options(target, true).await
    }

    async fn load_with_options(&self, target: &str, fetch_scripts: bool) -> Result<LoadedPage> {
        let normalized = normalize_target(target);
        if normalized.starts_with("http://") || normalized.starts_with("https://") {
            let mut page = fetch_page(&normalized).await?;
            let mut visited = HashSet::new();
            visited.insert(page.url.clone());

            for _ in 0..MAX_META_REFRESH_HOPS {
                let Some((delay_secs, next_url)) = extract_meta_refresh(&page.html, &page.url)
                else {
                    break;
                };
                if delay_secs > 5
                    || !(next_url.starts_with("http://") || next_url.starts_with("https://"))
                    || extract_origin(&next_url) != page.origin
                    || visited.contains(&next_url)
                {
                    break;
                }
                visited.insert(next_url.clone());
                match fetch_page(&next_url).await {
                    Ok(next_page) => {
                        visited.insert(next_page.url.clone());
                        page = next_page;
                    }
                    Err(_) => break,
                }
            }

            let css_urls = extract_stylesheet_urls(&page.html, &page.url);
            let stylesheets = fetch_external_stylesheets(&css_urls, None).await;
            let scripts = if fetch_scripts {
                let script_urls = extract_script_urls(&page.html, &page.url, &page.origin);
                fetch_external_scripts(&script_urls, None).await
            } else {
                HashMap::new()
            };
            Ok(LoadedPage {
                url: page.url,
                origin: page.origin,
                html: page.html,
                stylesheets,
                scripts,
            })
        } else {
            let raw_bytes = fs::read(&normalized)
                .map_err(|err| anyhow!("failed to read local fixture '{normalized}': {err}"))?;
            let html = decode_local_html(raw_bytes);
            let base_dir = Path::new(&normalized).parent();
            let css_urls = extract_stylesheet_urls(&html, "file://local-fixture");
            let stylesheets = fetch_external_stylesheets(&css_urls, base_dir).await;
            let scripts = if fetch_scripts {
                let script_urls =
                    extract_script_urls(&html, "file://local-fixture", "file://local-fixture");
                fetch_external_scripts(&script_urls, base_dir).await
            } else {
                HashMap::new()
            };
            Ok(LoadedPage {
                url: normalized,
                origin: "file://local-fixture".to_string(),
                html,
                stylesheets,
                scripts,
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

async fn fetch_external_scripts(
    urls: &[String],
    local_base_dir: Option<&Path>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if urls.is_empty() {
        return out;
    }

    let client = build_http_client().ok();
    for script_url in urls.iter().take(MAX_EXTERNAL_SCRIPTS) {
        if script_url.starts_with("http://") || script_url.starts_with("https://") {
            if let Some(http) = &client
                && let Ok(resp) = http
                    .get(script_url)
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                && resp.status().is_success()
                && let Ok(bytes) = resp.bytes().await
                && bytes.len() <= MAX_EXTERNAL_SCRIPT_BYTES
            {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                out.insert(script_url.clone(), text);
            }
        } else if let Some(dir) = local_base_dir {
            let candidate = dir.join(script_url);
            if let Ok(bytes) = fs::read(candidate)
                && bytes.len() <= MAX_EXTERNAL_SCRIPT_BYTES
            {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                out.insert(script_url.clone(), text);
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
                scripts: HashMap::new(),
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
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn spawn_single_server<F>(max_requests: usize, handler: F) -> (String, thread::JoinHandle<()>)
    where
        F: Fn(&str) -> (&'static str, &'static str, String) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");
        let handle = thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, content_type, body) = handler(path);
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (base_url, handle)
    }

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

    #[tokio::test]
    async fn follows_same_origin_meta_refresh_blocks_cross_origin_and_falls_back_on_error() {
        // Ensure loopback test servers bypass any sandbox/system HTTP_PROXY
        let existing_no_proxy = std::env::var("NO_PROXY")
            .or_else(|_| std::env::var("no_proxy"))
            .unwrap_or_default();
        if !existing_no_proxy.contains("127.0.0.1") {
            let next_no_proxy = if existing_no_proxy.trim().is_empty() {
                "127.0.0.1,localhost".to_string()
            } else {
                format!("{existing_no_proxy},127.0.0.1,localhost")
            };
            // SAFETY: No other tests in this crate read or mutate proxy environment variables concurrently.
            unsafe {
                std::env::set_var("NO_PROXY", &next_no_proxy);
                std::env::set_var("no_proxy", &next_no_proxy);
            }
        }

        // 1. Same-origin meta-refresh redirects to /target and extracts target's stylesheet
        let (base_same, handle_same) = spawn_single_server(3, |path| match path {
            "/start" => (
                "200 OK",
                "text/html; charset=utf-8",
                r#"<html><body><noscript><meta http-equiv="refresh" content="0;url=/target"></noscript></body></html>"#.to_string(),
            ),
            "/target" => (
                "200 OK",
                "text/html; charset=utf-8",
                r#"<html><head><link rel="stylesheet" href="/style.css"></head><body><h1>Enable JS</h1></body></html>"#.to_string(),
            ),
            "/style.css" => ("200 OK", "text/css", "h1 { color: #111111; }".to_string()),
            _ => ("404 Not Found", "text/plain", "not found".to_string()),
        });

        let loaded = DefaultPageLoader
            .load(&format!("{base_same}/start"))
            .await
            .expect("same-origin meta refresh succeeds");
        assert_eq!(loaded.url, format!("{base_same}/target"));
        assert!(loaded.html.contains("Enable JS"));
        assert_eq!(loaded.stylesheets, vec!["h1 { color: #111111; }".to_string()]);
        let _ = handle_same.join();

        // 2. Cross-origin meta-refresh must NOT be followed
        let (base_cross, handle_cross) = spawn_single_server(1, |_| {
            (
                "200 OK",
                "text/html; charset=utf-8",
                r#"<html><head><meta http-equiv="refresh" content="0;url=https://evil.example/phish"></head><body><p>Origin page</p></body></html>"#.to_string(),
            )
        });

        let cross_loaded = DefaultPageLoader
            .load(&format!("{base_cross}/cross"))
            .await
            .expect("cross-origin page returns without following redirect");
        assert_eq!(cross_loaded.url, format!("{base_cross}/cross"));
        assert!(cross_loaded.html.contains("Origin page"));
        let _ = handle_cross.join();

        // 3. Same-origin meta-refresh whose hop returns 500 falls back to the <noscript> page
        let (base_err, handle_err) = spawn_single_server(2, |path| match path {
            "/start" => (
                "200 OK",
                "text/html; charset=utf-8",
                r#"<html><body><noscript><meta http-equiv="refresh" content="0;url=/broken"><div style="display:block">Fallback Notice</div></noscript></body></html>"#.to_string(),
            ),
            _ => ("500 Internal Server Error", "text/plain", "boom".to_string()),
        });

        let fallback_loaded = DefaultPageLoader
            .load(&format!("{base_err}/start"))
            .await
            .expect("failed meta-refresh hop falls back to noscript page");
        assert_eq!(fallback_loaded.url, format!("{base_err}/start"));
        assert!(fallback_loaded.html.contains("Fallback Notice"));
        let _ = handle_err.join();
    }
}
