use anyhow::{Result, anyhow, bail};
use engine_layout::{LayoutTree, Viewport, compute_layout};
use engine_net::fetch_page;
use engine_parser::parse_html_to_semantic;
use semantic_dom::{ActionCapabilities, AgentSecurityPolicy, SafeAgentNode, TrustLevel};
use std::{env, fs};

const DEFAULT_TARGET: &str = "https://example.com";

#[derive(Debug, Clone, PartialEq)]
struct CliConfig {
    target: String,
    json_output: bool,
    viewport: Viewport,
    viewport_only: bool,
    show_layout: bool,
}

fn parse_viewport(raw: &str) -> Result<Viewport> {
    let normalized = raw.trim().to_ascii_lowercase();
    let (w_str, h_str) = normalized
        .split_once('x')
        .ok_or_else(|| anyhow!("invalid --viewport '{raw}': expected WxH (e.g. 1280x720)"))?;
    let width: f32 = w_str
        .parse()
        .map_err(|_| anyhow!("invalid viewport width in '{raw}'"))?;
    let height: f32 = h_str
        .parse()
        .map_err(|_| anyhow!("invalid viewport height in '{raw}'"))?;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        bail!("viewport dimensions must be positive numbers: '{raw}'");
    }
    Ok(Viewport::new(width, height))
}

fn parse_cli_args<I, S>(args: I) -> Result<CliConfig>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut json_output = false;
    let mut viewport = Viewport::default();
    let mut viewport_only = false;
    let mut show_layout = false;
    let mut target = None;

    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => json_output = true,
            "--viewport-only" => viewport_only = true,
            "--show-layout" => show_layout = true,
            "--viewport" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow!("--viewport requires a WxH value (e.g. 1280x720)"))?;
                viewport = parse_viewport(&raw)?;
            }
            other if other.starts_with("--viewport=") => {
                let raw = &other["--viewport=".len()..];
                viewport = parse_viewport(raw)?;
            }
            _ if target.is_none() => target = Some(arg),
            _ => {}
        }
    }

    Ok(CliConfig {
        target: target.unwrap_or_else(|| DEFAULT_TARGET.to_string()),
        json_output,
        viewport,
        viewport_only,
        show_layout,
    })
}

fn default_strict_policy(require_in_viewport: bool) -> AgentSecurityPolicy {
    // Política estricta: solo lectura/clic, bloquea iframes externos, texto oculto y campos password
    AgentSecurityPolicy {
        min_trust_level: TrustLevel::WebContent,
        permitted_actions: ActionCapabilities::READ | ActionCapabilities::CLICK,
        allow_sensitive_fields: false,
        require_in_viewport,
    }
}

fn format_output(
    origin: &str,
    total_nodes: usize,
    safe_nodes: &[SafeAgentNode],
    layout_tree: &LayoutTree,
    json_output: bool,
    show_layout: bool,
) -> Result<String> {
    if json_output {
        return Ok(serde_json::to_string_pretty(safe_nodes)?);
    }

    let mut lines = Vec::with_capacity(safe_nodes.len() + 3);
    lines.push(format!("Origen: {origin}"));
    lines.push(format!(
        "Nodos totales en grafo: {total_nodes} | Nodos seguros expuestos al LLM: {} | Viewport: {}x{}\n",
        safe_nodes.len(),
        layout_tree.viewport.width,
        layout_tree.viewport.height,
    ));

    for node in safe_nodes {
        let mut line = format!(
            "[{:?}] {} -> {:?} (acciones: {:?})",
            node.id, node.role, node.text, node.actions
        );
        if show_layout && let Some(computed) = layout_tree.get(node.id) {
            line.push_str(&format!(
                " | box=({:.0}, {:.0}, {:.0}x{:.0}) in_viewport={}",
                computed.rect.x,
                computed.rect.y,
                computed.rect.width,
                computed.rect.height,
                computed.in_viewport,
            ));
        }
        lines.push(line);
    }

    Ok(lines.join("\n"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let config = parse_cli_args(env::args().skip(1))?;

    let (origin, html) =
        if config.target.starts_with("http://") || config.target.starts_with("https://") {
            let page = fetch_page(&config.target).await?;
            (page.origin, page.html)
        } else {
            let content = fs::read_to_string(&config.target)?;
            ("file://local-fixture".to_string(), content)
        };

    let mut graph = parse_html_to_semantic(&html, &origin)?;
    let layout_tree = compute_layout(&mut graph, config.viewport)?;
    let safe_nodes = graph.project_for_agent(&default_strict_policy(config.viewport_only));
    let output = format_output(
        &origin,
        graph.nodes.len(),
        &safe_nodes,
        &layout_tree,
        config.json_output,
        config.show_layout,
    )?;

    println!("{output}");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn parse_cli_args_handles_defaults_and_flags() {
        assert_eq!(
            parse_cli_args(Vec::<String>::new()).expect("defaults"),
            CliConfig {
                target: DEFAULT_TARGET.to_string(),
                json_output: false,
                viewport: Viewport::default(),
                viewport_only: false,
                show_layout: false,
            }
        );

        assert_eq!(
            parse_cli_args([
                "--json",
                "--viewport",
                "800x600",
                "--viewport-only",
                "--show-layout",
                "tests/fixtures/layout_attacks.html",
            ])
            .expect("all flags"),
            CliConfig {
                target: "tests/fixtures/layout_attacks.html".to_string(),
                json_output: true,
                viewport: Viewport::new(800.0, 600.0),
                viewport_only: true,
                show_layout: true,
            }
        );

        assert_eq!(
            parse_cli_args(["tests/fixtures/basic_article.html", "--viewport=1024x768"])
                .expect("equals viewport syntax"),
            CliConfig {
                target: "tests/fixtures/basic_article.html".to_string(),
                json_output: false,
                viewport: Viewport::new(1024.0, 768.0),
                viewport_only: false,
                show_layout: false,
            }
        );

        assert!(parse_cli_args(["--viewport", "invalid"]).is_err());
        assert!(parse_cli_args(["--viewport", "0x720"]).is_err());
    }

    #[test]
    fn format_output_renders_text_layout_and_json_for_fixtures() {
        let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/layout_attacks.html");
        let html = fs::read_to_string(fixture_path).expect("fixture readable");
        let mut graph =
            parse_html_to_semantic(&html, "file://local-fixture").expect("fixture parses cleanly");
        let layout_tree = compute_layout(&mut graph, Viewport::new(1280.0, 720.0)).expect("layout");

        let full_safe = graph.project_for_agent(&default_strict_policy(false));
        let text = format_output(
            "file://local-fixture",
            graph.nodes.len(),
            &full_safe,
            &layout_tree,
            false,
            true,
        )
        .expect("text format");

        assert!(text.contains("Layout Security Demo"));
        assert!(text.contains("Below-the-fold footer content."));
        assert!(text.contains("box=("));
        assert!(!text.contains("OVERLAY_OCCLUDED_INJECTION"));
        assert!(!text.contains("OFFSCREEN_LEFT_INJECTION"));
        assert!(!text.contains("ZERO_SIZE_CLIPPED_INJECTION"));

        let viewport_safe = graph.project_for_agent(&default_strict_policy(true));
        let json = format_output(
            "file://local-fixture",
            graph.nodes.len(),
            &viewport_safe,
            &layout_tree,
            true,
            false,
        )
        .expect("json format");
        let parsed: Vec<SafeAgentNode> =
            serde_json::from_str(&json).expect("valid SafeAgentNode JSON");
        assert_eq!(parsed.len(), viewport_safe.len());
        assert!(json.contains("Visible above-the-fold content."));
        assert!(!json.contains("Below-the-fold footer content."));
    }
}

