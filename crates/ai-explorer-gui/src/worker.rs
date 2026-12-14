use crate::copilot::{LlmSettings, interpret_prompt, run_llm_turn};
use ai_runtime::{
    ActionOutcome, AgentAction, AgentObservation, AgentSession, AuditEntry,
    AutofillExecutionReport, ComparisonReport, DefaultPageLoader, LocalVault, RuntimeConfig,
    ToolDefinition, ToolInvocation, compare_targets, probe_read_only_buy_block,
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
                session.set_config(next_cfg);
                send(AppEvent::Snapshot(Box::new(make_snapshot(
                    &session,
                    render_options,
                ))));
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
                Ok(bytes) => match image::load_from_memory(&bytes) {
                    Ok(decoded) => {
                        let rgba_img = decoded.to_rgba8();
                        let (w, h) = rgba_img.dimensions();
                        let _ = tx.send(AppEvent::ImageLoaded {
                            src,
                            width: w as usize,
                            height: h as usize,
                            rgba: rgba_img.into_raw(),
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

pub fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:").or_else(|| uri.strip_prefix("DATA:"))?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.to_ascii_lowercase().contains(";base64") {
        return None;
    }
    let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(&compact)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&compact))
        .ok()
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
}
