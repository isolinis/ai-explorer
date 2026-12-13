use anyhow::{Result, anyhow};
use engine_net::{extract_origin, fetch_page};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::future::Future;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedPage {
    pub url: String,
    pub origin: String,
    pub html: String,
}

pub trait PageLoader {
    fn load(&self, target: &str) -> impl Future<Output = Result<LoadedPage>> + Send;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultPageLoader;

impl PageLoader for DefaultPageLoader {
    async fn load(&self, target: &str) -> Result<LoadedPage> {
        if target.starts_with("http://") || target.starts_with("https://") {
            let page = fetch_page(target).await?;
            Ok(LoadedPage {
                url: page.url,
                origin: page.origin,
                html: page.html,
            })
        } else {
            let html = fs::read_to_string(target)
                .map_err(|err| anyhow!("failed to read local fixture '{target}': {err}"))?;
            Ok(LoadedPage {
                url: target.to_string(),
                origin: "file://local-fixture".to_string(),
                html,
            })
        }
    }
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
