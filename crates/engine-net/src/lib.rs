use anyhow::Result;
use url::{Origin, Url};

pub struct FetchedPage {
    pub url: String,
    pub origin: String,
    pub html: String,
}

pub async fn fetch_page(url: &str) -> Result<FetchedPage> {
    let client = reqwest::Client::builder()
        .user_agent("AI-Explorer/0.1 (SemanticEngine)")
        .build()?;

    let response = client.get(url).send().await?.error_for_status()?;
    let final_url = response.url().to_string();
    let origin = extract_origin(&final_url);
    let html = response.text().await?;

    Ok(FetchedPage {
        url: final_url,
        origin,
        html,
    })
}

pub fn extract_origin(raw_url: &str) -> String {
    match Url::parse(raw_url) {
        Ok(parsed) => match parsed.origin() {
            Origin::Tuple(_, _, _) => parsed.origin().ascii_serialization(),
            Origin::Opaque(_) => "local://document".to_string(),
        },
        Err(_) => "local://document".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_origin_parses_standard_urls() {
        assert_eq!(
            extract_origin("https://example.com/docs/intro?page=1#top"),
            "https://example.com"
        );
        assert_eq!(
            extract_origin("http://localhost:8080/api/v1"),
            "http://localhost:8080"
        );
        assert_eq!(
            extract_origin("https://example.com:443/default-port"),
            "https://example.com"
        );
    }

    #[test]
    fn extract_origin_strips_userinfo_credentials() {
        assert_eq!(
            extract_origin("https://alice:secret@example.com/dashboard"),
            "https://example.com"
        );
    }

    #[test]
    fn extract_origin_falls_back_for_opaque_or_invalid_urls() {
        assert_eq!(extract_origin("file:///tmp/page.html"), "local://document");
        assert_eq!(extract_origin("tests/fixtures/basic.html"), "local://document");
        assert_eq!(extract_origin("data:text/html,<h1>Hi</h1>"), "local://document");
    }
}
