use anyhow::Result;
use reqwest::{Certificate, Client, header};
use std::time::Duration;
use url::{Origin, Url};

pub struct FetchedPage {
    pub url: String,
    pub origin: String,
    pub html: String,
}

/// Construye un cliente HTTP reutilizable con timeout y soporte estándar para `SSL_CERT_FILE`
/// (necesario en entornos con proxy HTTPS corporativo o local en Windows/Schannel).
pub fn build_http_client() -> Result<Client> {
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::ACCEPT,
        header::HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        ),
    );

    let mut builder = Client::builder()
        .user_agent("AI-Explorer/0.1 (SemanticEngine)")
        .default_headers(headers)
        .timeout(Duration::from_secs(20));

    if let Ok(cert_path) = std::env::var("SSL_CERT_FILE")
        && let Ok(pem_bytes) = std::fs::read(&cert_path)
    {
        for block in split_pem_certificates(&pem_bytes) {
            if let Ok(cert) = Certificate::from_pem(&block) {
                builder = builder.add_root_certificate(cert);
            }
        }
    }

    Ok(builder.build()?)
}

pub async fn fetch_page(url: &str) -> Result<FetchedPage> {
    let client = build_http_client()?;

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

/// Descarga los bytes crudos de una imagen con cabecera `Accept: image/*` y soporte `SSL_CERT_FILE`.
pub async fn fetch_image_bytes(url: &str) -> Result<Vec<u8>> {
    let client = build_http_client()?;
    let response = client
        .get(url)
        .header(
            header::ACCEPT,
            "image/webp,image/png,image/jpeg,image/gif,*/*;q=0.8",
        )
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?;
    Ok(response.bytes().await?.to_vec())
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

fn split_pem_certificates(pem_bytes: &[u8]) -> Vec<Vec<u8>> {
    let text = String::from_utf8_lossy(pem_bytes);
    let begin_marker = "-----BEGIN CERTIFICATE-----";
    let end_marker = "-----END CERTIFICATE-----";
    let mut certs = Vec::new();
    let mut rest = text.as_ref();

    while let Some(start) = rest.find(begin_marker) {
        let from_begin = &rest[start..];
        let Some(end_rel) = from_begin.find(end_marker) else {
            break;
        };
        let end_idx = end_rel + end_marker.len();
        certs.push(from_begin.as_bytes()[..end_idx].to_vec());
        rest = &from_begin[end_idx..];
    }

    certs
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
        assert_eq!(
            extract_origin("tests/fixtures/basic.html"),
            "local://document"
        );
        assert_eq!(
            extract_origin("data:text/html,<h1>Hi</h1>"),
            "local://document"
        );
    }

    #[test]
    fn split_pem_certificates_extracts_multiple_blocks() {
        let bundle = b"comment\n-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----\n\n-----BEGIN CERTIFICATE-----\nBBB\n-----END CERTIFICATE-----\n";
        let blocks = split_pem_certificates(bundle);
        assert_eq!(blocks.len(), 2);
        assert!(String::from_utf8_lossy(&blocks[0]).contains("AAA"));
        assert!(String::from_utf8_lossy(&blocks[1]).contains("BBB"));
    }

    #[test]
    fn build_http_client_succeeds() {
        assert!(build_http_client().is_ok());
    }
}
