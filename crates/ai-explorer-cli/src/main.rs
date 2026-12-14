use ai_runtime::{
    ActionOutcome, AgentAction, AgentObservation, AgentSession, DefaultPageLoader, JsPolicy,
    RuntimeConfig, compare_targets, format_comparison_table, tool_definitions_for_policy,
};
use anyhow::{Result, anyhow, bail};
use engine_layout::Viewport;
use engine_render::{RenderOptions, build_display_list, render_ascii, render_svg};
use semantic_dom::{ActionCapabilities, AgentSecurityPolicy, SemanticNodeId, TrustLevel};
use serde_json::json;
use std::io::{self, BufRead, Write};
use std::{env, fs};

const DEFAULT_TARGET: &str = "https://example.com";

#[derive(Debug, Clone, PartialEq)]
struct CliConfig {
    target: String,
    json_output: bool,
    viewport: Viewport,
    viewport_only: bool,
    show_layout: bool,
    allow_type: bool,
    allow_submit: bool,
    allow_sensitive: bool,
    same_origin_only: bool,
    print_tools: bool,
    actions_file: Option<String>,
    repl: bool,
    render_svg_path: Option<String>,
    render_ascii: bool,
    security_overlay: bool,
    reader_mode: bool,
    compare_mode: bool,
    compare_targets: Vec<String>,
    no_js: bool,
    js_no_network: bool,
    print_console: bool,
    show_help: bool,
}

fn usage_text() -> &'static str {
    "ai-explorer-cli — AI-first semantic browser CLI

USAGE:
  ai-explorer-cli [OPTIONS] [URL_OR_FIXTURE]

OPTIONS:
  -h, --help                 Show this help message and exit
      --json                 Emit structured JSON output
      --viewport <WxH>       Set viewport dimensions (default: 1280x720)
      --viewport-only        Filter observations and actions to IN_VIEWPORT nodes
      --show-layout          Include layout bounding boxes in text output
      --allow-type           Permit TYPE_TEXT actions in the security policy
      --allow-submit         Permit SUBMIT actions in the security policy
      --allow-sensitive      Allow sensitive fields structurally (values stay redacted)
      --same-origin-only     Block cross-origin navigation
      --print-tools          Print policy-filtered LLM tool JSON schemas and exit
      --actions <FILE.json>  Execute a JSON array of AgentActions and report results
      --repl                 Start an interactive terminal session
      --render-svg <FILE>    Render viewport SVG (with Set-of-Marks badges) to FILE
      --render-ascii         Render an 80x24 ASCII wireframe preview to stdout
      --security-overlay     Show dashed diagnostic boxes for blocked nodes in renders
      --reader               Reconstruct clean verified Reader view (strip cookies/ads/injections)
      --compare <T1> <T2>... Compare multiple URLs/fixtures in parallel READ_ONLY semantic mode
      --no-js                Disable sandboxed JavaScript execution
      --js-no-network        Block JS fetch()/XHR even for same-origin requests
      --print-console        Print JavaScript console and security block log after load

REPL COMMANDS:
  observe | click <id> | type <id> <text> | submit <id> | scroll <dx> <dy>
  navigate <target> | back | render <out.svg> | ascii | overlay <on|off>
  tools | audit | help | quit

EXAMPLES:
  ai-explorer-cli --show-layout https://example.com
  ai-explorer-cli --render-ascii --security-overlay tests/fixtures/layout_attacks.html
  ai-explorer-cli --viewport-only --allow-type --allow-submit --actions tests/fixtures/sample_actions.json tests/fixtures/interactive_form.html"
}

impl CliConfig {
    fn render_options(&self) -> RenderOptions {
        RenderOptions {
            show_security_overlay: self.security_overlay,
            reader_mode: self.reader_mode,
            ..RenderOptions::default()
        }
    }

    fn runtime_config(&self) -> RuntimeConfig {
        let mut permitted_actions = ActionCapabilities::READ | ActionCapabilities::CLICK;
        if self.allow_type {
            permitted_actions |= ActionCapabilities::TYPE_TEXT;
        }
        if self.allow_submit {
            permitted_actions |= ActionCapabilities::SUBMIT;
        }

        let js = if self.no_js {
            JsPolicy::disabled()
        } else if self.js_no_network {
            JsPolicy::no_network()
        } else {
            JsPolicy::sandboxed_default()
        };

        RuntimeConfig {
            policy: AgentSecurityPolicy {
                min_trust_level: TrustLevel::WebContent,
                permitted_actions,
                allow_sensitive_fields: self.allow_sensitive,
                require_in_viewport: self.viewport_only,
            },
            same_origin_only: self.same_origin_only,
            allowed_origins: None,
            max_actions: None,
            js,
        }
    }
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
    let mut allow_type = false;
    let mut allow_submit = false;
    let mut allow_sensitive = false;
    let mut same_origin_only = false;
    let mut print_tools = false;
    let mut actions_file = None;
    let mut repl = false;
    let mut render_svg_path = None;
    let mut render_ascii = false;
    let mut security_overlay = false;
    let mut reader_mode = false;
    let mut compare_mode = false;
    let mut compare_targets = Vec::new();
    let mut no_js = false;
    let mut js_no_network = false;
    let mut print_console = false;
    let mut show_help = false;
    let mut target = None;

    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => show_help = true,
            "--json" => json_output = true,
            "--viewport-only" => viewport_only = true,
            "--show-layout" => show_layout = true,
            "--allow-type" => allow_type = true,
            "--allow-submit" => allow_submit = true,
            "--allow-sensitive" => allow_sensitive = true,
            "--same-origin-only" => same_origin_only = true,
            "--print-tools" => print_tools = true,
            "--repl" => repl = true,
            "--render-ascii" => render_ascii = true,
            "--security-overlay" => security_overlay = true,
            "--reader" => reader_mode = true,
            "--compare" => compare_mode = true,
            "--no-js" => no_js = true,
            "--js-no-network" => js_no_network = true,
            "--print-console" => print_console = true,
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
            "--actions" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow!("--actions requires a JSON file path"))?;
                actions_file = Some(raw);
            }
            other if other.starts_with("--actions=") => {
                actions_file = Some(other["--actions=".len()..].to_string());
            }
            "--render-svg" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow!("--render-svg requires an output SVG path"))?;
                render_svg_path = Some(raw);
            }
            other if other.starts_with("--render-svg=") => {
                render_svg_path = Some(other["--render-svg=".len()..].to_string());
            }
            unknown if unknown.starts_with('-') => {
                bail!("unknown option '{unknown}' (run with --help for usage)");
            }
            _ if compare_mode => compare_targets.push(arg),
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
        allow_type,
        allow_submit,
        allow_sensitive,
        same_origin_only,
        print_tools,
        actions_file,
        repl,
        render_svg_path,
        render_ascii,
        security_overlay,
        reader_mode,
        compare_mode,
        compare_targets,
        no_js,
        js_no_network,
        print_console,
        show_help,
    })
}

fn format_observation(
    observation: &AgentObservation,
    json_output: bool,
    show_layout: bool,
) -> Result<String> {
    if json_output {
        return Ok(serde_json::to_string_pretty(&observation.nodes)?);
    }

    let mut lines = Vec::with_capacity(observation.nodes.len() + 3);
    lines.push(format!("Origen: {}", observation.origin));
    lines.push(format!(
        "Nodos totales en grafo: {} | Nodos seguros expuestos al LLM: {} | Viewport: {}x{} (scroll {}, {})\n",
        observation.total_nodes,
        observation.nodes.len(),
        observation.viewport.width,
        observation.viewport.height,
        observation.viewport.scroll_x,
        observation.viewport.scroll_y,
    ));

    for node in &observation.nodes {
        let mut line = format!(
            "[{:?}] {} -> {:?} (acciones: {:?})",
            node.id, node.role, node.text, node.actions
        );
        if show_layout && let Some(bounds) = observation.bounds.get(&node.id) {
            line.push_str(&format!(
                " | box=({:.0}, {:.0}, {:.0}x{:.0}) in_viewport={}",
                bounds.rect.x,
                bounds.rect.y,
                bounds.rect.width,
                bounds.rect.height,
                bounds.in_viewport,
            ));
        }
        lines.push(line);
    }

    Ok(lines.join("\n"))
}

#[derive(Debug, Clone, PartialEq)]
enum ReplCommand {
    Observe,
    Action(AgentAction),
    Tools,
    Audit,
    RenderSvg(String),
    Ascii,
    Overlay(bool),
    Help,
    Quit,
}

fn parse_repl_command(line: &str) -> Result<Option<ReplCommand>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Ok(None);
    }

    let mut parts = trimmed.splitn(3, char::is_whitespace);
    let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
    let arg1 = parts.next().map(str::trim).filter(|s| !s.is_empty());
    let arg2 = parts.next().map(str::trim).filter(|s| !s.is_empty());

    match cmd.as_str() {
        "observe" | "obs" => Ok(Some(ReplCommand::Observe)),
        "tools" => Ok(Some(ReplCommand::Tools)),
        "audit" => Ok(Some(ReplCommand::Audit)),
        "ascii" => Ok(Some(ReplCommand::Ascii)),
        "render" => {
            let path = trimmed
                .split_once(char::is_whitespace)
                .map(|(_, rest)| rest.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("usage: render <output.svg>"))?
                .to_string();
            Ok(Some(ReplCommand::RenderSvg(path)))
        }
        "overlay" => match arg1.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("on" | "true" | "1") => Ok(Some(ReplCommand::Overlay(true))),
            Some("off" | "false" | "0") => Ok(Some(ReplCommand::Overlay(false))),
            _ => bail!("usage: overlay <on|off>"),
        },
        "help" | "?" => Ok(Some(ReplCommand::Help)),
        "quit" | "exit" => Ok(Some(ReplCommand::Quit)),
        "back" => Ok(Some(ReplCommand::Action(AgentAction::Back))),
        "click" => {
            let id = parse_usize_arg(arg1, "click <node_id>")?;
            Ok(Some(ReplCommand::Action(AgentAction::Click {
                node_id: SemanticNodeId(id),
            })))
        }
        "submit" => {
            let id = parse_usize_arg(arg1, "submit <form_id>")?;
            Ok(Some(ReplCommand::Action(AgentAction::Submit {
                form_id: SemanticNodeId(id),
            })))
        }
        "type" => {
            let id = parse_usize_arg(arg1, "type <node_id> <text>")?;
            let text = arg2
                .ok_or_else(|| anyhow!("usage: type <node_id> <text>"))?
                .to_string();
            Ok(Some(ReplCommand::Action(AgentAction::TypeText {
                node_id: SemanticNodeId(id),
                text,
            })))
        }
        "scroll" => {
            let dx: f32 = arg1
                .ok_or_else(|| anyhow!("usage: scroll <delta_x> <delta_y>"))?
                .parse()
                .map_err(|_| anyhow!("invalid delta_x in scroll command"))?;
            let dy: f32 = arg2
                .ok_or_else(|| anyhow!("usage: scroll <delta_x> <delta_y>"))?
                .parse()
                .map_err(|_| anyhow!("invalid delta_y in scroll command"))?;
            Ok(Some(ReplCommand::Action(AgentAction::Scroll {
                delta_x: dx,
                delta_y: dy,
            })))
        }
        "navigate" | "nav" => {
            let target = trimmed
                .split_once(char::is_whitespace)
                .map(|(_, rest)| rest.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("usage: navigate <url_or_fixture>"))?
                .to_string();
            Ok(Some(ReplCommand::Action(AgentAction::Navigate { target })))
        }
        _ => bail!("unknown command '{cmd}'. Type 'help' for available commands."),
    }
}

fn parse_usize_arg(arg: Option<&str>, usage: &str) -> Result<usize> {
    let raw = arg.ok_or_else(|| anyhow!("usage: {usage}"))?;
    raw.parse::<usize>()
        .map_err(|_| anyhow!("invalid node id '{raw}' (usage: {usage})"))
}

async fn run_actions_script(
    session: &mut AgentSession,
    actions: Vec<AgentAction>,
    loader: &DefaultPageLoader,
    json_output: bool,
    show_layout: bool,
) -> Result<String> {
    let mut outcomes: Vec<ActionOutcome> = Vec::with_capacity(actions.len());
    for action in actions {
        let outcome = session.execute(action, loader).await?;
        outcomes.push(outcome);
    }

    let final_obs = session.observe();
    if json_output {
        let report = json!({
            "outcomes": outcomes,
            "observation": final_obs,
            "audit_log": session.audit_log(),
        });
        return Ok(serde_json::to_string_pretty(&report)?);
    }

    let mut out = Vec::new();
    for outcome in &outcomes {
        out.push(format!(
            "[step {}] {:?} -> {:?}",
            outcome.step, outcome.decision, outcome.effect
        ));
    }
    out.push(String::new());
    out.push(format_observation(&final_obs, false, show_layout)?);
    Ok(out.join("\n"))
}

fn render_session_svg(session: &AgentSession, options: &RenderOptions) -> String {
    let dl = build_display_list(
        session.graph(),
        session.layout_tree(),
        &session.config().policy,
        options,
    );
    render_svg(&dl, options)
}

fn render_session_ascii(session: &AgentSession, options: &RenderOptions) -> String {
    let dl = build_display_list(
        session.graph(),
        session.layout_tree(),
        &session.config().policy,
        options,
    );
    render_ascii(&dl, 80, 24)
}

async fn run_repl(
    session: &mut AgentSession,
    loader: &DefaultPageLoader,
    show_layout: bool,
    json_output: bool,
    mut render_options: RenderOptions,
) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    writeln!(
        stdout,
        "AI-Explorer REPL ready on {} (type 'help' for commands)",
        session.url()
    )?;

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let command = match parse_repl_command(&line) {
            Ok(Some(cmd)) => cmd,
            Ok(None) => continue,
            Err(err) => {
                writeln!(stdout, "Error: {err}")?;
                continue;
            }
        };

        match command {
            ReplCommand::Quit => break,
            ReplCommand::Help => {
                writeln!(
                    stdout,
                    "Commands: observe | click <id> | type <id> <text> | submit <id> | scroll <dx> <dy> | navigate <target> | back | render <out.svg> | ascii | overlay <on|off> | tools | audit | quit"
                )?;
            }
            ReplCommand::Observe => {
                let obs = session.observe();
                writeln!(
                    stdout,
                    "{}",
                    format_observation(&obs, json_output, show_layout)?
                )?;
            }
            ReplCommand::Tools => {
                writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(&session.tool_definitions())?
                )?;
            }
            ReplCommand::Audit => {
                writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(session.audit_log())?
                )?;
            }
            ReplCommand::RenderSvg(path) => {
                let svg = render_session_svg(session, &render_options);
                fs::write(&path, svg)?;
                writeln!(stdout, "Rendered SVG to {path}")?;
            }
            ReplCommand::Ascii => {
                writeln!(stdout, "{}", render_session_ascii(session, &render_options))?;
            }
            ReplCommand::Overlay(enabled) => {
                render_options.show_security_overlay = enabled;
                writeln!(stdout, "Security overlay: {}", if enabled { "on" } else { "off" })?;
            }
            ReplCommand::Action(action) => match session.execute(action, loader).await {
                Ok(outcome) => {
                    writeln!(stdout, "{}", serde_json::to_string(&outcome)?)?;
                }
                Err(err) => {
                    writeln!(stdout, "Execution error: {err}")?;
                }
            },
        }
    }

    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let config = parse_cli_args(env::args().skip(1))?;
    if config.show_help {
        println!("{}", usage_text());
        return Ok(());
    }
    let runtime_config = config.runtime_config();
    let render_options = config.render_options();

    if config.print_tools {
        let tools = tool_definitions_for_policy(&runtime_config.policy);
        println!("{}", serde_json::to_string_pretty(&tools)?);
        return Ok(());
    }

    let loader = DefaultPageLoader;
    if config.compare_mode {
        if config.compare_targets.is_empty() {
            bail!("--compare requires at least one URL or fixture path");
        }
        let report = compare_targets(&config.compare_targets, &loader).await;
        if config.json_output {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{}", format_comparison_table(&report));
        }
        return Ok(());
    }

    let mut session =
        AgentSession::open(&config.target, &loader, config.viewport, runtime_config).await?;

    if config.print_console {
        println!("=== JS Console ({} entries) ===", session.js_console().len());
        for entry in session.js_console() {
            println!("[{:?}] ({}) {}", entry.level, entry.source, entry.message);
        }
    }

    if let Some(actions_path) = &config.actions_file {
        let raw = fs::read_to_string(actions_path)
            .map_err(|err| anyhow!("failed to read actions file '{actions_path}': {err}"))?;
        let actions: Vec<AgentAction> = serde_json::from_str(&raw)?;
        let report = run_actions_script(
            &mut session,
            actions,
            &loader,
            config.json_output,
            config.show_layout,
        )
        .await?;
        println!("{report}");
        if let Some(svg_path) = &config.render_svg_path {
            let svg = render_session_svg(&session, &render_options);
            fs::write(svg_path, svg)?;
            eprintln!("Rendered SVG to {svg_path}");
        }
        if config.render_ascii {
            println!("{}", render_session_ascii(&session, &render_options));
        }
        return Ok(());
    }

    if config.repl {
        return run_repl(
            &mut session,
            &loader,
            config.show_layout,
            config.json_output,
            render_options,
        )
        .await;
    }

    if let Some(svg_path) = &config.render_svg_path {
        let svg = render_session_svg(&session, &render_options);
        fs::write(svg_path, svg)?;
        println!("Rendered SVG to {svg_path}");
        if !config.render_ascii && !config.json_output {
            return Ok(());
        }
    }

    if config.render_ascii {
        println!("{}", render_session_ascii(&session, &render_options));
        if !config.json_output {
            return Ok(());
        }
    }

    let observation = session.observe();
    let output = format_observation(&observation, config.json_output, config.show_layout)?;
    println!("{output}");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai_runtime::AuditDecision;
    use semantic_dom::SafeAgentNode;
    use std::path::PathBuf;

    fn fixture_path(name: &str) -> String {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn parse_cli_args_handles_runtime_and_layout_flags() {
        let cfg = parse_cli_args([
            "--json",
            "--viewport",
            "800x600",
            "--viewport-only",
            "--show-layout",
            "--allow-type",
            "--allow-submit",
            "--allow-sensitive",
            "--same-origin-only",
            "--actions",
            "script.json",
            "--render-svg",
            "out.svg",
            "--render-ascii",
            "--security-overlay",
            "tests/fixtures/interactive_form.html",
        ])
        .expect("parse flags");

        assert_eq!(cfg.target, "tests/fixtures/interactive_form.html");
        assert!(cfg.json_output);
        assert_eq!(cfg.viewport, Viewport::new(800.0, 600.0));
        assert!(cfg.viewport_only);
        assert!(cfg.show_layout);
        assert!(cfg.allow_type);
        assert!(cfg.allow_submit);
        assert!(cfg.allow_sensitive);
        assert!(cfg.same_origin_only);
        assert_eq!(cfg.actions_file.as_deref(), Some("script.json"));
        assert_eq!(cfg.render_svg_path.as_deref(), Some("out.svg"));
        assert!(cfg.render_ascii);
        assert!(cfg.security_overlay);

        let runtime_cfg = cfg.runtime_config();
        assert!(
            runtime_cfg
                .policy
                .permitted_actions
                .contains(ActionCapabilities::TYPE_TEXT | ActionCapabilities::SUBMIT)
        );
        assert!(runtime_cfg.policy.allow_sensitive_fields);
        assert!(runtime_cfg.same_origin_only);

        assert!(parse_cli_args(["--viewport", "bad"]).is_err());
        assert!(parse_cli_args(["--actions"]).is_err());
        assert!(parse_cli_args(["--unknown-flag"]).is_err());
        assert!(parse_cli_args(["-h"]).expect("short help").show_help);
        assert!(parse_cli_args(["--help"]).expect("long help").show_help);
    }

    #[tokio::test]
    async fn sample_actions_fixture_runs_cleanly_against_interactive_form() {
        let loader = DefaultPageLoader;
        let form_path = fixture_path("interactive_form.html");
        let actions_path = fixture_path("sample_actions.json");
        let raw_actions = fs::read_to_string(&actions_path).expect("sample actions readable");
        let actions: Vec<AgentAction> =
            serde_json::from_str(&raw_actions).expect("sample actions valid JSON");

        let cfg = parse_cli_args([
            "--viewport-only",
            "--allow-type",
            "--allow-submit",
            &form_path,
        ])
        .expect("args");
        let mut session = AgentSession::open(
            &cfg.target,
            &loader,
            cfg.viewport,
            cfg.runtime_config(),
        )
        .await
        .expect("open session");

        let report = run_actions_script(&mut session, actions, &loader, true, false)
            .await
            .expect("run sample script");

        assert_eq!(session.audit_log().len(), 5);
        assert_eq!(session.audit_log()[0].decision, AuditDecision::Allowed);
        assert_eq!(session.audit_log()[1].decision, AuditDecision::Allowed);
        assert_eq!(
            session.audit_log()[2].decision,
            AuditDecision::Denied(ai_runtime::PolicyDenialReason::SensitiveFieldBlocked)
        );
        assert_eq!(session.audit_log()[3].decision, AuditDecision::Allowed);
        assert_eq!(session.audit_log()[4].decision, AuditDecision::Allowed);
        assert!(report.contains("rust semantic browser"));
        assert!(!report.contains("blocked-secret-attempt"));
    }

    #[test]
    fn parse_repl_command_supports_all_interactive_commands() {
        assert_eq!(
            parse_repl_command("observe").unwrap(),
            Some(ReplCommand::Observe)
        );
        assert_eq!(
            parse_repl_command("click 12").unwrap(),
            Some(ReplCommand::Action(AgentAction::Click {
                node_id: SemanticNodeId(12),
            }))
        );
        assert_eq!(
            parse_repl_command("type 5 hello world").unwrap(),
            Some(ReplCommand::Action(AgentAction::TypeText {
                node_id: SemanticNodeId(5),
                text: "hello world".to_string(),
            }))
        );
        assert_eq!(
            parse_repl_command("submit 4").unwrap(),
            Some(ReplCommand::Action(AgentAction::Submit {
                form_id: SemanticNodeId(4),
            }))
        );
        assert_eq!(
            parse_repl_command("scroll 0 600").unwrap(),
            Some(ReplCommand::Action(AgentAction::Scroll {
                delta_x: 0.0,
                delta_y: 600.0,
            }))
        );
        assert_eq!(
            parse_repl_command("navigate tests/fixtures/basic_article.html").unwrap(),
            Some(ReplCommand::Action(AgentAction::Navigate {
                target: "tests/fixtures/basic_article.html".to_string(),
            }))
        );
        assert_eq!(
            parse_repl_command("back").unwrap(),
            Some(ReplCommand::Action(AgentAction::Back))
        );
        assert_eq!(parse_repl_command("audit").unwrap(), Some(ReplCommand::Audit));
        assert_eq!(
            parse_repl_command("render out.svg").unwrap(),
            Some(ReplCommand::RenderSvg("out.svg".to_string()))
        );
        assert_eq!(parse_repl_command("ascii").unwrap(), Some(ReplCommand::Ascii));
        assert_eq!(
            parse_repl_command("overlay on").unwrap(),
            Some(ReplCommand::Overlay(true))
        );
        assert_eq!(
            parse_repl_command("overlay off").unwrap(),
            Some(ReplCommand::Overlay(false))
        );
        assert_eq!(parse_repl_command("quit").unwrap(), Some(ReplCommand::Quit));
        assert!(parse_repl_command("invalid_cmd").is_err());
    }

    #[tokio::test]
    async fn render_helpers_generate_svg_and_ascii_without_leaking_attacks() {
        let loader = DefaultPageLoader;
        let path = fixture_path("layout_attacks.html");
        let cfg = parse_cli_args(["--security-overlay", &path]).expect("args");
        let session = AgentSession::open(
            &cfg.target,
            &loader,
            cfg.viewport,
            cfg.runtime_config(),
        )
        .await
        .expect("session");

        let svg = render_session_svg(&session, &cfg.render_options());
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("Layout Security Demo"));
        assert!(svg.contains("BLOCKED[HIDDEN]"));
        assert!(!svg.contains("OVERLAY_OCCLUDED_INJECTION"));
        assert!(!svg.contains("OFFSCREEN_LEFT_INJECTION"));
        assert!(!svg.contains("ZERO_SIZE_CLIPPED_INJECTION"));

        let ascii = render_session_ascii(&session, &cfg.render_options());
        assert!(ascii.contains("Layout Security Demo"));
        assert!(ascii.contains("BLOCKED[HIDDEN]"));
        assert!(!ascii.contains("OVERLAY_OCCLUDED_INJECTION"));
    }

    #[tokio::test]
    async fn session_backed_cli_executes_scripted_actions_on_interactive_fixture() {
        let loader = DefaultPageLoader;
        let path = fixture_path("interactive_form.html");
        let cfg = parse_cli_args([
            "--allow-type",
            "--allow-submit",
            "--viewport-only",
            &path,
        ])
        .expect("args");

        let mut session = AgentSession::open(
            &cfg.target,
            &loader,
            cfg.viewport,
            cfg.runtime_config(),
        )
        .await
        .expect("open session");

        let obs_before = session.observe();
        let query_input = obs_before
            .nodes
            .iter()
            .find(|n| n.text.as_deref() == Some("Search Query"))
            .expect("search query input")
            .id;
        let form_id = obs_before
            .nodes
            .iter()
            .find(|n| matches!(n.role, semantic_dom::SemanticRole::Form))
            .expect("form")
            .id;

        let actions = vec![
            AgentAction::TypeText {
                node_id: query_input,
                text: "rust semantic dom".to_string(),
            },
            AgentAction::Submit { form_id },
            AgentAction::Scroll {
                delta_x: 0.0,
                delta_y: 800.0,
            },
        ];

        let json_report = run_actions_script(&mut session, actions, &loader, true, false)
            .await
            .expect("run script");

        assert!(json_report.contains("rust semantic dom"));
        assert!(json_report.contains("Below Fold Confirm"));
        assert!(!json_report.contains("Hidden Trap Button"));
        assert_eq!(session.audit_log().len(), 3);
        assert!(
            session
                .audit_log()
                .iter()
                .all(|e| e.decision == AuditDecision::Allowed)
        );

        let obs_json = format_observation(&session.observe(), true, false).expect("obs json");
        let nodes: Vec<SafeAgentNode> = serde_json::from_str(&obs_json).expect("valid nodes");
        assert!(!nodes.is_empty());
    }
}
