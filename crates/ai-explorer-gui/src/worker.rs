use crate::copilot::{LlmSettings, interpret_prompt, run_llm_turn};
use ai_runtime::{
    ActionOutcome, AgentAction, AgentObservation, AgentSession, AuditEntry,
    AutofillExecutionReport, ComparisonReport, DefaultPageLoader, JsConsoleEntry, LocalVault,
    RuntimeConfig, ToolDefinition, ToolInvocation, compare_targets, probe_read_only_buy_block,
};
use semantic_dom::SemanticNodeId;
use base64::Engine;
use eframe::egui;
use engine_layout::Viewport;
use engine_net::fetch_image_bytes;
use engine_render::{DisplayCommand, DisplayList, RenderOptions, build_display_list, render_svg};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;
use tokio::sync::mpsc as tokio_mpsc;

const MAX_IMAGES_PER_PAGE: usize = 32;

const FALLBACK_WELCOME_HTML: &str = r#"<!DOCTYPE html>
<html>
<body>
  <main>
    <h1>AI Explorer</h1>
    <p>Welcome to AI Explorer — enter any https:// URL or local HTML fixture in the address bar above.</p>
    <p>Toggle X-Ray in the top bar to inspect Security Overlay diagnostics and Set-of-Marks badges.</p>
  </main>
</body>
</html>"#;

#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub url: String,
    pub origin: String,
    pub observation: AgentObservation,
    pub display_list: DisplayList,
    pub audit_log: Vec<AuditEntry>,
    pub js_console: Vec<JsConsoleEntry>,
    pub tool_definitions: Vec<ToolDefinition>,
    pub config: RuntimeConfig,
    pub render_options: RenderOptions,
}

#[derive(Debug, Clone)]
pub enum AppCommand {
    Navigate(String),
    Reload,
    Back,
    Execute(AgentAction),
    UpdateConfig(RuntimeConfig),
    UpdateRenderOptions(RenderOptions),
    ResizeViewport(f32, f32),
    ExportSvg(String),
    RunComparison(Vec<String>),
    ProbeBuyBlock(String),
    RunLocalAutofill(LocalVault),
    HumanType {
        node_id: SemanticNodeId,
        text: String,
    },
    HumanSubmitFromInput(SemanticNodeId),
    HumanSubmit(SemanticNodeId),
    EvalJsConsole(String),
    CopilotPrompt {
        prompt: String,
        llm: Option<LlmSettings>,
    },
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    Snapshot(Box<UiSnapshot>),
    ComparisonReady(ComparisonReport),
    BuyBlockProbeResult {
        target: String,
        verdict: String,
    },
    AutofillDone(AutofillExecutionReport),
    ImageLoaded {
        src: String,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    ImageFailed {
        src: String,
        reason: String,
    },
    ActionFeedback(ActionOutcome),
    CopilotMessage { sender: String, text: String },
    Status(String),
    Error(String),
}

pub fn spawn_worker(
    initial_target: String,
    initial_viewport: Viewport,
    initial_config: RuntimeConfig,
    initial_render: RenderOptions,
    ctx: egui::Context,
) -> (tokio_mpsc::UnboundedSender<AppCommand>, Receiver<AppEvent>) {
    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel::<AppCommand>();
    let (evt_tx, evt_rx) = mpsc::channel::<AppEvent>();

    thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                let _ = evt_tx.send(AppEvent::Error(format!(
                    "failed to start tokio runtime: {err}"
                )));
                ctx.request_repaint();
                return;
            }
        };

        rt.block_on(worker_loop(
            initial_target,
            initial_viewport,
            initial_config,
            initial_render,
            cmd_rx,
            evt_tx,
            ctx,
        ));
    });

    (cmd_tx, evt_rx)
}

async fn worker_loop(
    initial_target: String,
    initial_viewport: Viewport,
    initial_config: RuntimeConfig,
    mut render_options: RenderOptions,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<AppCommand>,
    evt_tx: Sender<AppEvent>,
    ctx: egui::Context,
) {
    let loader = DefaultPageLoader;
    let send = |evt: AppEvent| {
        let _ = evt_tx.send(evt);
        ctx.request_repaint();
    };

    send(AppEvent::Status(format!("Loading {initial_target}…")));

    let mut session = match AgentSession::open(
        &initial_target,
        &loader,
        initial_viewport,
        initial_config.clone(),
    )
    .await
    {
        Ok(session) => {
            send(AppEvent::Status(format!("Loaded {}", session.url())));
            session
        }
        Err(err) => {
            send(AppEvent::Error(format!(
                "Could not load '{initial_target}': {err}. Showing welcome page."
            )));
            AgentSession::from_html(
                "local://welcome",
                "local://welcome",
                FALLBACK_WELCOME_HTML,
                initial_viewport,
                initial_config,
            )
            .expect("welcome HTML must parse")
        }
    };

    let mut requested_images: HashSet<String> = HashSet::new();
    let initial_snap = make_snapshot(&session, render_options);
    spawn_image_fetches(&initial_snap, &mut requested_images, &evt_tx, &ctx);
    send(AppEvent::Snapshot(Box::new(initial_snap)));

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            AppCommand::Navigate(target) => {
                send(AppEvent::Status(format!("Navigating to {target}…")));
                match session
                    .execute(AgentAction::Navigate { target }, &loader)
                    .await
                {
                    Ok(outcome) => {
                        requested_images.clear();
                        send(AppEvent::ActionFeedback(outcome));
                        let snap = make_snapshot(&session, render_options);
                        spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                        send(AppEvent::Snapshot(Box::new(snap)));
                        send(AppEvent::Status(format!("Loaded {}", session.url())));
                    }
                    Err(err) => send(AppEvent::Error(format!("Navigation error: {err}"))),
                }
            }
            AppCommand::Reload => {
                send(AppEvent::Status(format!("Reloading {}…", session.url())));
                match session.reload(&loader).await {
                    Ok(()) => {
                        requested_images.clear();
                        let snap = make_snapshot(&session, render_options);
                        spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                        send(AppEvent::Snapshot(Box::new(snap)));
                        send(AppEvent::Status(format!("Reloaded {}", session.url())));
                    }
                    Err(err) => send(AppEvent::Error(format!("Reload error: {err}"))),
                }
            }
            AppCommand::Back => match session.execute(AgentAction::Back, &loader).await {
                Ok(outcome) => {
                    send(AppEvent::ActionFeedback(outcome));
                    let snap = make_snapshot(&session, render_options);
                    spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                    send(AppEvent::Snapshot(Box::new(snap)));
                    send(AppEvent::Status(format!("On {}", session.url())));
                }
                Err(err) => send(AppEvent::Error(format!("Back error: {err}"))),
            },
            AppCommand::Execute(action) => match session.execute(action, &loader).await {
                Ok(outcome) => {
                    send(AppEvent::ActionFeedback(outcome));
                    let snap = make_snapshot(&session, render_options);
                    spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                    send(AppEvent::Snapshot(Box::new(snap)));
                }
                Err(err) => send(AppEvent::Error(format!("Action error: {err}"))),
            },
            AppCommand::UpdateConfig(next_cfg) => {
                let js_toggled = session.config().js.enabled != next_cfg.js.enabled;
                session.set_config(next_cfg);
                if js_toggled {
                    let mode_lbl = if session.config().js.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    match session.reload(&loader).await {
                        Ok(()) => {
                            requested_images.clear();
                            let snap = make_snapshot(&session, render_options);
                            spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                            send(AppEvent::Snapshot(Box::new(snap)));
                            send(AppEvent::Status(format!(
                                "JavaScript {mode_lbl} — reloaded {}",
                                session.url()
                            )));
                        }
                        Err(err) => {
                            send(AppEvent::Snapshot(Box::new(make_snapshot(
                                &session,
                                render_options,
                            ))));
                            send(AppEvent::Error(format!("JS reload error: {err}")));
                        }
                    }
                } else {
                    send(AppEvent::Snapshot(Box::new(make_snapshot(
                        &session,
                        render_options,
                    ))));
                }
            }
            AppCommand::UpdateRenderOptions(next_opts) => {
                render_options = next_opts;
                send(AppEvent::Snapshot(Box::new(make_snapshot(
                    &session,
                    render_options,
                ))));
            }
            AppCommand::ResizeViewport(width, height) => {
                if let Err(err) = session.resize_viewport(width, height) {
                    send(AppEvent::Error(format!("Resize layout error: {err}")));
                } else {
                    let snap = make_snapshot(&session, render_options);
                    spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                    send(AppEvent::Snapshot(Box::new(snap)));
                }
            }
            AppCommand::ExportSvg(path) => {
                let dl = build_display_list(
                    session.graph(),
                    session.layout_tree(),
                    &session.config().policy,
                    &render_options,
                );
                let svg = render_svg(&dl, &render_options);
                match fs::write(&path, svg) {
                    Ok(()) => send(AppEvent::Status(format!("Exported SVG to {path}"))),
                    Err(err) => send(AppEvent::Error(format!("SVG export failed: {err}"))),
                }
            }
            AppCommand::RunComparison(targets) => {
                send(AppEvent::Status(format!(
                    "Comparing {} sources in pure semantic READ_ONLY mode…",
                    targets.len()
                )));
                let report = compare_targets(&targets, &loader).await;
                send(AppEvent::Status(format!(
                    "Compared {} sources in {} ms (READ_ONLY enforced)",
                    report.rows.len(),
                    report.total_ms
                )));
                send(AppEvent::ComparisonReady(report));
            }
            AppCommand::ProbeBuyBlock(target) => {
                let verdict = probe_read_only_buy_block(&target, &loader).await;
                send(AppEvent::Status(verdict.clone()));
                send(AppEvent::BuyBlockProbeResult { target, verdict });
            }
            AppCommand::RunLocalAutofill(vault) => {
                let report = session.execute_local_autofill(&vault);
                let status = format!(
                    "Local autofill filled {} fields ({} redacted in audit) — SUBMIT locked for agent",
                    report.filled_count, report.redacted_count
                );
                send(AppEvent::AutofillDone(report));
                send(AppEvent::Snapshot(Box::new(make_snapshot(
                    &session,
                    render_options,
                ))));
                send(AppEvent::Status(status));
            }
            AppCommand::HumanType { node_id, text } => {
                if let Err(err) = session.human_type_text(node_id, text) {
                    send(AppEvent::Error(format!("Input edit error: {err}")));
                } else {
                    send(AppEvent::Snapshot(Box::new(make_snapshot(
                        &session,
                        render_options,
                    ))));
                }
            }
            AppCommand::HumanSubmitFromInput(node_id) => {
                if let Some(search_url) = session.build_form_get_url(node_id) {
                    send(AppEvent::Status(format!("Searching {search_url}…")));
                    match session
                        .execute(
                            AgentAction::Navigate {
                                target: search_url.clone(),
                            },
                            &loader,
                        )
                        .await
                    {
                        Ok(outcome) => {
                            requested_images.clear();
                            send(AppEvent::ActionFeedback(outcome));
                            let snap = make_snapshot(&session, render_options);
                            spawn_image_fetches(&snap, &mut requested_images, &evt_tx, &ctx);
                            send(AppEvent::Snapshot(Box::new(snap)));
                            send(AppEvent::Status(format!("Loaded {}", session.url())));
                        }
                        Err(err) => send(AppEvent::Error(format!("Search navigation error: {err}"))),
                    }
                } else if let Some(form_id) = session.enclosing_form(node_id) {
                    match session.execute_human_submit(form_id) {
                        Ok(outcome) => {
                            send(AppEvent::ActionFeedback(outcome));
                            send(AppEvent::Snapshot(Box::new(make_snapshot(
                                &session,
                                render_options,
                            ))));
                            send(AppEvent::Status(format!(
                                "Form #{} submitted by human Enter key",
                                form_id.0
                            )));
                        }
                        Err(err) => send(AppEvent::Error(format!("Form submit error: {err}"))),
                    }
                } else {
                    send(AppEvent::Status(format!("Updated input #{}", node_id.0)));
                }
            }
            AppCommand::HumanSubmit(form_id) => match session.execute_human_submit(form_id) {
                Ok(outcome) => {
                    send(AppEvent::ActionFeedback(outcome));
                    send(AppEvent::Snapshot(Box::new(make_snapshot(
                        &session,
                        render_options,
                    ))));
                    send(AppEvent::Status(format!(
                        "Form #{} submitted via physical human confirmation",
                        form_id.0
                    )));
                }
                Err(err) => send(AppEvent::Error(format!("Human submit error: {err}"))),
            },
            AppCommand::EvalJsConsole(code) => {
                match session.eval_js_console(&code) {
                    Ok(result) => {
                        send(AppEvent::Snapshot(Box::new(make_snapshot(
                            &session,
                            render_options,
                        ))));
                        send(AppEvent::Status(format!("JS => {result}")));
                    }
                    Err(err) => {
                        send(AppEvent::Snapshot(Box::new(make_snapshot(
                            &session,
                            render_options,
                        ))));
                        send(AppEvent::Error(format!("JS error: {err}")));
                    }
                }
            }
            AppCommand::CopilotPrompt { prompt, llm } => {
                if let Some(settings) = llm
                    && settings.enabled
                {
                    send(AppEvent::Status(format!(
                        "Calling LLM ({})…",
                        settings.model
                    )));
                    let obs = session.observe();
                    let tools = session.tool_definitions();
                    match run_llm_turn(&settings, &prompt, &obs, &tools).await {
                        Ok(turn) => {
                            if let Some(text) = turn.assistant_text {
                                send(AppEvent::CopilotMessage {
                                    sender: format!("LLM ({})", settings.model),
                                    text,
                                });
                            }
                            for invocation in turn.invocations {
                                match invocation {
                                    ToolInvocation::Observe => {
                                        let current = session.observe();
                                        send(AppEvent::CopilotMessage {
                                            sender: "Runtime".to_string(),
                                            text: format!(
                                                "Observed {} safe nodes on {}",
                                                current.nodes.len(),
                                                current.url
                                            ),
                                        });
                                    }
                                    ToolInvocation::Execute(action) => {
                                        match session.execute(action, &loader).await {
                                            Ok(outcome) => {
                                                send(AppEvent::CopilotMessage {
                                                    sender: "Runtime".to_string(),
                                                    text: format!(
                                                        "[step {}] {:?} -> {:?}",
                                                        outcome.step,
                                                        outcome.decision,
                                                        outcome.effect
                                                    ),
                                                });
                                                send(AppEvent::ActionFeedback(outcome));
                                            }
                                            Err(err) => {
                                                send(AppEvent::Error(format!(
                                                    "Tool execution failed: {err}"
                                                )));
                                            }
                                        }
                                    }
                                }
                            }
                            send(AppEvent::Snapshot(Box::new(make_snapshot(
                                &session,
                                render_options,
                            ))));
                            send(AppEvent::Status("LLM turn complete".to_string()));
                        }
                        Err(err) => {
                            send(AppEvent::CopilotMessage {
                                sender: "LLM Error".to_string(),
                                text: format!("Request failed: {err}"),
                            });
                            send(AppEvent::Error(format!("LLM request failed: {err}")));
                        }
                    }
                } else {
                    let obs = session.observe();
                    let dl = build_display_list(
                        session.graph(),
                        session.layout_tree(),
                        &session.config().policy,
                        &render_options,
                    );
                    let plan = interpret_prompt(&prompt, &obs, &dl);
                    send(AppEvent::CopilotMessage {
                        sender: "Copilot".to_string(),
                        text: plan.reply,
                    });
                    for action in plan.actions {
                        match session.execute(action, &loader).await {
                            Ok(outcome) => {
                                send(AppEvent::CopilotMessage {
                                    sender: "Runtime".to_string(),
                                    text: format!(
                                        "[step {}] {:?} -> {:?}",
                                        outcome.step, outcome.decision, outcome.effect
                                    ),
                                });
                                send(AppEvent::ActionFeedback(outcome));
                            }
                            Err(err) => send(AppEvent::Error(format!("Action error: {err}"))),
                        }
                    }
                    send(AppEvent::Snapshot(Box::new(make_snapshot(
                        &session,
                        render_options,
                    ))));
                }
            }
        }
    }
}

fn spawn_image_fetches(
    snapshot: &UiSnapshot,
    requested: &mut HashSet<String>,
    evt_tx: &Sender<AppEvent>,
    ctx: &egui::Context,
) {
    let page_url = snapshot.url.clone();
    let mut to_fetch = Vec::new();

    for cmd in &snapshot.display_list.commands {
        if let DisplayCommand::DrawImage { src, .. } = cmd
            && !requested.contains(src)
            && to_fetch.len() < MAX_IMAGES_PER_PAGE
        {
            requested.insert(src.clone());
            to_fetch.push(src.clone());
        }
    }

    for src in to_fetch {
        let tx = evt_tx.clone();
        let repaint_ctx = ctx.clone();
        let base_url = page_url.clone();
        tokio::spawn(async move {
            let bytes_res: Result<Vec<u8>, String> = if src.to_ascii_lowercase().starts_with("data:")
            {
                decode_data_uri(&src).ok_or_else(|| "unsupported or invalid data: URI".to_string())
            } else if src.starts_with("http://") || src.starts_with("https://") {
                fetch_image_bytes(&src).await.map_err(|e| e.to_string())
            } else {
                let candidate = Path::new(&base_url)
                    .parent()
                    .map(|p| p.join(&src))
                    .unwrap_or_else(|| Path::new(&src).to_path_buf());
                fs::read(candidate).map_err(|e| e.to_string())
            };

            match bytes_res {
                Ok(bytes) => match decode_image_to_rgba(&src, &bytes) {
                    Ok((width, height, rgba)) => {
                        let _ = tx.send(AppEvent::ImageLoaded {
                            src,
                            width,
                            height,
                            rgba,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::ImageFailed {
                            src,
                            reason: format!("decode failed: {err}"),
                        });
                    }
                },
                Err(reason) => {
                    let _ = tx.send(AppEvent::ImageFailed { src, reason });
                }
            }
            repaint_ctx.request_repaint();
        });
    }
}

pub fn decode_image_to_rgba(src: &str, bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    if is_svg_input(src, bytes) {
        return rasterize_svg_to_rgba(bytes);
    }
    let decoded = image::load_from_memory(bytes).map_err(|err| err.to_string())?;
    let rgba_img = decoded.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    Ok((w as usize, h as usize, rgba_img.into_raw()))
}

fn shared_svg_fontdb() -> &'static Arc<resvg::usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTDB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
}

fn is_svg_input(src: &str, bytes: &[u8]) -> bool {
    let lower_src = src.trim().to_ascii_lowercase();
    if lower_src.starts_with("data:image/svg+xml") {
        return true;
    }
    let path_part = lower_src
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    if path_part.ends_with(".svg") {
        return true;
    }

    let no_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let trimmed = trim_ascii_start(no_bom);
    starts_with_ignore_ascii_case(trimmed, b"<svg")
        || starts_with_ignore_ascii_case(trimmed, b"<?xml")
}

fn trim_ascii_start(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn rasterize_svg_to_rgba(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    let opt = resvg::usvg::Options {
        fontdb: Arc::clone(shared_svg_fontdb()),
        ..resvg::usvg::Options::default()
    };
    let tree = resvg::usvg::Tree::from_data(bytes, &opt)
        .map_err(|err| format!("svg parse failed: {err}"))?;
    let size = tree.size();
    let raw_w = size.width().max(1.0);
    let raw_h = size.height().max(1.0);

    let mut scale = if raw_w.max(raw_h) < 64.0 {
        2.0_f32
    } else {
        1.0_f32
    };
    let scaled_max = (raw_w * scale).max(raw_h * scale);
    if scaled_max > 1024.0 {
        scale *= 1024.0 / scaled_max;
    }

    let target_w = ((raw_w * scale).round() as u32).clamp(1, 1024);
    let target_h = ((raw_h * scale).round() as u32).clamp(1, 1024);
    let sx = target_w as f32 / size.width().max(f32::EPSILON);
    let sy = target_h as f32 / size.height().max(f32::EPSILON);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_w, target_h)
        .ok_or_else(|| format!("svg pixmap allocation failed for {target_w}x{target_h}"))?;
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny_skia::Pixmap stores premultiplied RGBA, whereas egui::ColorImage::from_rgba_unmultiplied
    // expects unmultiplied RGBA.
    let mut rgba = pixmap.take();
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for px in pixels {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a16 = a as u16;
            px[0] = ((px[0] as u16 * 255 + (a16 / 2)) / a16).min(255) as u8;
            px[1] = ((px[1] as u16 * 255 + (a16 / 2)) / a16).min(255) as u8;
            px[2] = ((px[2] as u16 * 255 + (a16 / 2)) / a16).min(255) as u8;
        }
    }

    Ok((target_w as usize, target_h as usize, rgba))
}

pub fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = if uri.len() >= 5 && uri[..5].eq_ignore_ascii_case("data:") {
        &uri[5..]
    } else {
        return None;
    };
    let (meta, payload) = rest.split_once(',')?;
    let meta_lower = meta.to_ascii_lowercase();
    let is_base64 = meta_lower.split(';').any(|part| part.trim() == "base64");
    if is_base64 {
        let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
        return base64::engine::general_purpose::STANDARD
            .decode(&compact)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&compact))
            .ok();
    }

    let media_type = meta_lower.split(';').next().unwrap_or("").trim();
    if media_type == "image/svg+xml" {
        return Some(percent_decode_rfc2397(payload));
    }

    None
}

fn percent_decode_rfc2397(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn make_snapshot(session: &AgentSession, render_options: RenderOptions) -> UiSnapshot {
    let observation = session.observe();
    let display_list = build_display_list(
        session.graph(),
        session.layout_tree(),
        &session.config().policy,
        &render_options,
    );
    UiSnapshot {
        url: session.url().to_string(),
        origin: session.origin().to_string(),
        observation,
        display_list,
        audit_log: session.audit_log().to_vec(),
        js_console: session.js_console().to_vec(),
        tool_definitions: session.tool_definitions(),
        config: session.config().clone(),
        render_options,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_data_uri_png() {
        // 1x1 PNG azul válido
        let uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let bytes = decode_data_uri(uri).expect("base64 decode");
        let img = image::load_from_memory(&bytes).expect("png decode");
        assert_eq!(img.width(), 1);
        assert_eq!(img.height(), 1);
    }

    #[test]
    fn worker_delivers_image_loaded_without_blocking_runtime() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/google_like.html")
            .to_string_lossy()
            .into_owned();
        let (_cmd_tx, evt_rx) = spawn_worker(
            fixture,
            Viewport::new(984.0, 638.0),
            RuntimeConfig::strict_default(),
            RenderOptions::default(),
            egui::Context::default(),
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut saw_image = false;
        while std::time::Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match evt_rx.recv_timeout(remaining) {
                Ok(AppEvent::ImageLoaded { width, height, .. }) => {
                    assert!(width > 0 && height > 0);
                    saw_image = true;
                    break;
                }
                Ok(AppEvent::ImageFailed { src, reason }) => {
                    panic!("ImageFailed for {src}: {reason}");
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        assert!(
            saw_image,
            "worker must deliver ImageLoaded asynchronously without waiting for another AppCommand"
        );
    }

    #[test]
    fn rasterizes_inline_svg_to_non_empty_unmultiplied_rgba() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#ff6600"/></svg>"##;
        let (width, height, rgba) =
            decode_image_to_rgba("https://news.ycombinator.com/y18.svg?v=1", svg)
                .expect("svg rasterization should succeed");
        assert_eq!(width, 64);
        assert_eq!(height, 64);
        assert_eq!(rgba.len(), width * height * 4);
        assert_eq!(&rgba[0..4], &[0xff, 0x66, 0x00, 0xff]);

        // Verify premultiplied -> unmultiplied conversion on semi-transparent pixels
        let semi_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#ff6600" fill-opacity="0.5"/></svg>"##;
        let (sw, sh, srgba) =
            decode_image_to_rgba("semi.svg", semi_svg).expect("semi-transparent svg should decode");
        assert_eq!((sw, sh), (32, 32));
        assert!(
            srgba[3] > 120 && srgba[3] < 136,
            "expected ~50% alpha, got {}",
            srgba[3]
        );
        assert!(
            srgba[0] >= 250,
            "expected unmultiplied red ~255, got {}",
            srgba[0]
        );
        assert!(
            (96..=108).contains(&srgba[1]),
            "expected unmultiplied green ~102, got {}",
            srgba[1]
        );
    }

    #[test]
    fn decodes_non_base64_svg_data_uri() {
        let uri = "data:image/svg+xml,%3Csvg%20xmlns%3D'http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg'%20width%3D'18'%20height%3D'18'%3E%3Crect%20width%3D'18'%20height%3D'18'%20fill%3D'orange'%2F%3E%3C%2Fsvg%3E";
        let bytes = decode_data_uri(uri).expect("non-base64 svg data URI should decode");
        let (width, height, rgba) =
            decode_image_to_rgba(uri, &bytes).expect("decoded svg data URI should rasterize");
        assert_eq!(width, 36);
        assert_eq!(height, 36);
        assert_eq!(rgba.len(), width * height * 4);
        assert_eq!(&rgba[0..4], &[255, 165, 0, 255]);

        // RFC 2397 keeps '+' literal in non-base64 data URIs
        let plus_uri = "data:image/svg+xml;utf8,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"><title>a+b</title></svg>";
        let plus_bytes = decode_data_uri(plus_uri).expect("utf8 svg data URI should decode");
        assert!(String::from_utf8_lossy(&plus_bytes).contains("a+b"));
    }

    #[test]
    fn rejects_invalid_svg_gracefully() {
        let err = decode_image_to_rgba("https://example.com/broken.svg", b"<svg><broken")
            .expect_err("invalid svg should return Err");
        assert!(!err.is_empty());

        let err_bom = decode_image_to_rgba("https://example.com/image", b"\xEF\xBB\xBF<svg><broken")
            .expect_err("invalid BOM svg should return Err");
        assert!(!err_bom.is_empty());
    }
}
