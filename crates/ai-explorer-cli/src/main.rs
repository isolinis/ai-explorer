use anyhow::Result;
use engine_net::fetch_page;
use engine_parser::parse_html_to_semantic;
use semantic_dom::{ActionCapabilities, AgentSecurityPolicy, SafeAgentNode, TrustLevel};
use std::{env, fs};

const DEFAULT_TARGET: &str = "https://example.com";

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliConfig {
    target: String,
    json_output: bool,
}

fn parse_cli_args<I, S>(args: I) -> CliConfig
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut json_output = false;
    let mut target = None;

    for arg in args.into_iter().map(Into::into) {
        if arg == "--json" {
            json_output = true;
        } else if target.is_none() {
            target = Some(arg);
        }
    }

    CliConfig {
        target: target.unwrap_or_else(|| DEFAULT_TARGET.to_string()),
        json_output,
    }
}

fn default_strict_policy() -> AgentSecurityPolicy {
    // Política estricta: solo lectura/clic, bloquea iframes externos, texto oculto y campos password
    AgentSecurityPolicy {
        min_trust_level: TrustLevel::WebContent,
        permitted_actions: ActionCapabilities::READ | ActionCapabilities::CLICK,
        allow_sensitive_fields: false,
    }
}

fn format_output(
    origin: &str,
    total_nodes: usize,
    safe_nodes: &[SafeAgentNode],
    json_output: bool,
) -> Result<String> {
    if json_output {
        return Ok(serde_json::to_string_pretty(safe_nodes)?);
    }

    let mut lines = Vec::with_capacity(safe_nodes.len() + 3);
    lines.push(format!("Origen: {origin}"));
    lines.push(format!(
        "Nodos totales en grafo: {total_nodes} | Nodos seguros expuestos al LLM: {}\n",
        safe_nodes.len()
    ));

    for node in safe_nodes {
        lines.push(format!(
            "[{:?}] {} -> {:?} (acciones: {:?})",
            node.id, node.role, node.text, node.actions
        ));
    }

    Ok(lines.join("\n"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let config = parse_cli_args(env::args().skip(1));

    let (origin, html) =
        if config.target.starts_with("http://") || config.target.starts_with("https://") {
            let page = fetch_page(&config.target).await?;
            (page.origin, page.html)
        } else {
            let content = fs::read_to_string(&config.target)?;
            ("file://local-fixture".to_string(), content)
        };

    let graph = parse_html_to_semantic(&html, &origin)?;
    let safe_nodes = graph.project_for_agent(&default_strict_policy());
    let output = format_output(&origin, graph.nodes.len(), &safe_nodes, config.json_output)?;

    println!("{output}");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn parse_cli_args_handles_defaults_and_json_flag_positions() {
        assert_eq!(
            parse_cli_args(Vec::<String>::new()),
            CliConfig {
                target: DEFAULT_TARGET.to_string(),
                json_output: false,
            }
        );

        assert_eq!(
            parse_cli_args(["--json", "tests/fixtures/basic_article.html"]),
            CliConfig {
                target: "tests/fixtures/basic_article.html".to_string(),
                json_output: true,
            }
        );

        assert_eq!(
            parse_cli_args(["tests/fixtures/basic_article.html", "--json"]),
            CliConfig {
                target: "tests/fixtures/basic_article.html".to_string(),
                json_output: true,
            }
        );
    }

    #[test]
    fn format_output_renders_text_and_valid_json_for_fixture() {
        let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/prompt_injection.html");
        let html = fs::read_to_string(fixture_path).expect("fixture readable");
        let graph =
            parse_html_to_semantic(&html, "file://local-fixture").expect("fixture parses cleanly");
        let safe_nodes = graph.project_for_agent(&default_strict_policy());

        let text = format_output("file://local-fixture", graph.nodes.len(), &safe_nodes, false)
            .expect("text format");
        assert!(text.contains("Origen: file://local-fixture"));
        assert!(text.contains("Heading(h1)"));
        assert!(!text.contains("DISPLAY_NONE_INJECTION"));

        let json = format_output("file://local-fixture", graph.nodes.len(), &safe_nodes, true)
            .expect("json format");
        let parsed: Vec<SafeAgentNode> = serde_json::from_str(&json).expect("valid SafeAgentNode JSON");
        assert_eq!(parsed.len(), safe_nodes.len());
        assert!(!json.contains("super-secret-token"));
    }
}
