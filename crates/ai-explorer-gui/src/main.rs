mod canvas;
mod copilot;
mod script;
mod worker;

use ai_runtime::{
    AgentAction, AuditDecision, AutofillExecutionReport, ComparisonReport, JsConsoleLevel,
    LocalVault, RuntimeConfig,
};
use canvas::{CanvasInteraction, FocusedInputState, render_canvas};
use copilot::LlmSettings;
use eframe::egui::{self, Color32, ColorImage, RichText, ScrollArea, TextureHandle, TextureOptions, vec2};
use engine_layout::Viewport;
use engine_render::RenderOptions;
use script::{GuiScriptRunner, GuiScriptStep, QaRunReport};
use semantic_dom::{ActionCapabilities, SemanticNodeId, SemanticRole};
use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::sync::mpsc::Receiver;
use tokio::sync::mpsc::UnboundedSender;
use worker::{AppCommand, AppEvent, UiSnapshot, spawn_worker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainView {
    Browser,
    Compare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Copilot,
    Console,
    Compare,
    Vault,
    Policy,
    Nodes,
    Audit,
}

struct ChatMessage {
    sender: String,
    text: String,
}

const LABEL_BACK_BUTTON: &str = "<";
const LABEL_RELOAD_BUTTON: &str = "Reload";
const LABEL_DEMOS_MENU: &str = "Demos v";
const LABEL_DEMO_SCENARIO_1: &str = "[1] Escenario 1: Comparar 4 Tiendas (READ_ONLY)";
const LABEL_DEMO_SCENARIO_2: &str = "[2] Escenario 2: Burocracia + Bóveda Local (No Submit)";
const LABEL_DEMO_SCENARIO_3: &str = "[3] Escenario 3: Clean Reader (Basura + Injections)";
const LABEL_DEMO_SCENARIO_4: &str = "[4] Escenario 4: App Interactiva JS + Sandbox";
const LABEL_OPEN_COMPARE_FULL: &str = "Abrir vista comparativa completa ->";
const LABEL_BACK_TO_BROWSER: &str = "<- Volver al navegador";
const LABEL_RUN_COMPARE: &str = "> Comparar ahora (READ_ONLY)";
const BADGE_TOP: &str = "[TOP]";
const TAG_SENSITIVE_LOCK: &str = "[LOCK] ";

fn format_compare_best_offer(best: &str) -> String {
    format!("{BADGE_TOP} Mejor oferta real en stock: {best}")
}

fn format_compare_sidebar_best(best: &str) -> String {
    format!("{BADGE_TOP} {best}")
}

fn format_compare_top_title(title: &str) -> String {
    format!("{BADGE_TOP} {title}")
}

fn format_compare_speed_metric(parse_ms: u64) -> String {
    format!("{parse_ms} ms (sin layout)")
}

fn format_compare_security_metric(blocked_or_noise: usize, locked_buttons: usize) -> String {
    format!(
        "[SEG] {blocked_or_noise} bloqueados/ruido · [LOCK] {locked_buttons} botones compra bloqueados"
    )
}

fn format_vault_entry_label(sensitive: bool, label: &str) -> String {
    let tag = if sensitive { TAG_SENSITIVE_LOCK } else { "" };
    format!("{tag}{label}:")
}

fn theme_blue(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(96, 165, 250)
    } else {
        Color32::from_rgb(37, 99, 235)
    }
}

fn theme_red(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(248, 113, 113)
    } else {
        Color32::from_rgb(220, 38, 38)
    }
}

fn theme_green(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(74, 222, 128)
    } else {
        Color32::from_rgb(22, 163, 74)
    }
}

fn theme_emerald(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(52, 211, 153)
    } else {
        Color32::from_rgb(5, 150, 105)
    }
}

fn shipping_warning_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(251, 191, 36)
    } else {
        Color32::from_rgb(180, 83, 9)
    }
}

fn copilot_sender_color(sender: &str, visuals: &egui::Visuals) -> Color32 {
    match sender {
        "You" => theme_blue(visuals.dark_mode),
        "LLM Error" => theme_red(visuals.dark_mode),
        "Runtime" => theme_green(visuals.dark_mode),
        _ => visuals.strong_text_color(),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SelectionFocusState {
    selected_node: Option<SemanticNodeId>,
    focused_input: Option<SemanticNodeId>,
    focused_input_text: String,
    focused_input_is_password: bool,
    focused_input_just_focused: bool,
    input_draft: String,
}

impl SelectionFocusState {
    fn clear(&mut self) {
        self.selected_node = None;
        self.clear_focus();
        self.input_draft.clear();
    }

    fn clear_focus(&mut self) {
        self.focused_input = None;
        self.focused_input_text.clear();
        self.focused_input_is_password = false;
        self.focused_input_just_focused = false;
    }

    fn on_snapshot_url(&mut self, prev_url: Option<&str>, next_url: &str) -> bool {
        let url_changed = prev_url.is_some_and(|prev| prev != next_url);
        if url_changed {
            self.clear();
        }
        url_changed
    }
}

struct AiExplorerApp {
    cmd_tx: UnboundedSender<AppCommand>,
    evt_rx: Receiver<AppEvent>,
    snapshot: Option<UiSnapshot>,
    address_bar: String,
    status_line: String,
    last_error: Option<String>,
    show_sidebar: bool,
    main_view: MainView,
    active_tab: SidebarTab,
    selection_focus: SelectionFocusState,
    node_filter: String,
    copilot_input: String,
    console_input: String,
    chat_history: Vec<ChatMessage>,
    llm_settings: LlmSettings,
    svg_export_path: String,
    last_canvas_size: (f32, f32),
    textures: HashMap<String, TextureHandle>,
    failed_images: HashMap<String, String>,
    compare_urls_input: String,
    comparison_report: Option<ComparisonReport>,
    buy_block_probes: HashMap<String, String>,
    local_vault: LocalVault,
    reveal_vault_secrets: bool,
    last_autofill_report: Option<AutofillExecutionReport>,
    script_runner: Option<GuiScriptRunner>,
}

impl AiExplorerApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        initial_target: String,
        script_runner: Option<GuiScriptRunner>,
    ) -> Self {
        let initial_config = RuntimeConfig::strict_default();
        let initial_render = RenderOptions {
            show_security_overlay: false,
            show_som_badges: true,
            show_legend: true,
            reader_mode: false,
        };
        let initial_viewport = Viewport::new(960.0, 700.0);

        let (cmd_tx, evt_rx) = spawn_worker(
            initial_target.clone(),
            initial_viewport,
            initial_config,
            initial_render,
            cc.egui_ctx.clone(),
        );

        Self {
            cmd_tx,
            evt_rx,
            snapshot: None,
            address_bar: initial_target,
            status_line: "Starting AI Explorer…".to_string(),
            last_error: None,
            show_sidebar: true,
            main_view: MainView::Browser,
            active_tab: SidebarTab::Copilot,
            selection_focus: SelectionFocusState::default(),
            node_filter: String::new(),
            copilot_input: String::new(),
            console_input: String::new(),
            chat_history: vec![ChatMessage {
                sender: "Copilot".to_string(),
                text: "AI Explorer ready! Try 'summarize', 'audit', 'find <text>', 'scroll down', or click directly on Set-of-Marks #id badges.".to_string(),
            }],
            llm_settings: LlmSettings::default(),
            svg_export_path: "target/browser_snapshot.svg".to_string(),
            last_canvas_size: (960.0, 700.0),
            textures: HashMap::new(),
            failed_images: HashMap::new(),
            compare_urls_input: [
                "tests/fixtures/compare_store_1.html",
                "tests/fixtures/compare_store_2.html",
                "tests/fixtures/compare_store_3.html",
                "tests/fixtures/compare_store_4.html",
            ]
            .join("\n"),
            comparison_report: None,
            buy_block_probes: HashMap::new(),
            local_vault: LocalVault::demo_profile(),
            reveal_vault_secrets: false,
            last_autofill_report: None,
            script_runner,
        }
    }

    fn clear_selection_and_focus(&mut self) {
        self.selection_focus.clear();
    }

    fn tick_gui_script(&mut self, ctx: &egui::Context) {
        let Some(mut runner) = self.script_runner.take() else {
            return;
        };

        runner.poll_screenshot_events(ctx);

        if let Some(step) = runner.next_due_step(ctx) {
            let cur_url = self
                .snapshot
                .as_ref()
                .map(|s| s.url.clone())
                .unwrap_or_else(|| self.address_bar.clone());
            let tex_count = self.textures.len();
            let fail_count = self.failed_images.len();

            match step {
                GuiScriptStep::WaitMs { ms } => {
                    runner.push_log("wait_ms", &cur_url, tex_count, fail_count, format!("{ms}ms"));
                    runner.delay_next(ms, ctx);
                }
                GuiScriptStep::Navigate { target } => {
                    self.main_view = MainView::Browser;
                    self.address_bar = target.clone();
                    self.clear_selection_and_focus();
                    self.send(AppCommand::Navigate(target.clone()));
                    runner.push_log("navigate", &cur_url, tex_count, fail_count, target);
                }
                GuiScriptStep::FocusAndType { text, input_index } => {
                    let found_input = self.snapshot.as_ref().and_then(|snap| {
                        snap.observation
                            .nodes
                            .iter()
                            .filter(|n| {
                                matches!(
                                    &n.role,
                                    SemanticRole::TextInput { input_type, .. }
                                    if input_type != "select" && input_type != "hidden"
                                )
                            })
                            .nth(input_index)
                            .map(|n| n.id)
                    });
                    if let Some(node_id) = found_input {
                        self.selection_focus.selected_node = Some(node_id);
                        self.selection_focus.focused_input = Some(node_id);
                        self.selection_focus.focused_input_text = text.clone();
                        self.selection_focus.focused_input_is_password = false;
                        self.selection_focus.focused_input_just_focused = true;
                        self.send(AppCommand::HumanType {
                            node_id,
                            text: text.clone(),
                        });
                        runner.push_log(
                            "focus_and_type",
                            &cur_url,
                            tex_count,
                            fail_count,
                            format!("input #{}: '{text}'", node_id.0),
                        );
                    } else {
                        runner.push_log(
                            "focus_and_type",
                            &cur_url,
                            tex_count,
                            fail_count,
                            format!("no input found at index {input_index}"),
                        );
                    }
                }
                GuiScriptStep::PressEnter => {
                    if let Some(node_id) = self.selection_focus.focused_input {
                        self.clear_selection_and_focus();
                        self.send(AppCommand::HumanSubmitFromInput(node_id));
                        runner.push_log(
                            "press_enter",
                            &cur_url,
                            tex_count,
                            fail_count,
                            format!("submitted from input #{}", node_id.0),
                        );
                    } else {
                        runner.push_log(
                            "press_enter",
                            &cur_url,
                            tex_count,
                            fail_count,
                            "no focused input".to_string(),
                        );
                    }
                }
                GuiScriptStep::SetView { view } => {
                    match view.as_str() {
                        "browser" => self.main_view = MainView::Browser,
                        "compare" => {
                            self.main_view = MainView::Compare;
                            self.active_tab = SidebarTab::Compare;
                        }
                        "vault_tab" => {
                            self.main_view = MainView::Browser;
                            self.show_sidebar = true;
                            self.active_tab = SidebarTab::Vault;
                        }
                        "reader_on" | "reader_off" | "xray_on" | "xray_off" | "som_on"
                        | "som_off" => {
                            self.main_view = MainView::Browser;
                            if let Some(snap) = &self.snapshot {
                                let mut opts = snap.render_options;
                                match view.as_str() {
                                    "reader_on" => opts.reader_mode = true,
                                    "reader_off" => opts.reader_mode = false,
                                    "xray_on" => opts.show_security_overlay = true,
                                    "xray_off" => opts.show_security_overlay = false,
                                    "som_on" => opts.show_som_badges = true,
                                    "som_off" => opts.show_som_badges = false,
                                    _ => {}
                                }
                                self.send(AppCommand::UpdateRenderOptions(opts));
                            }
                        }
                        _ => {}
                    }
                    runner.push_log("set_view", &cur_url, tex_count, fail_count, view);
                }
                GuiScriptStep::SetTab { tab } => {
                    self.show_sidebar = true;
                    match tab.as_str() {
                        "console" => self.active_tab = SidebarTab::Console,
                        "compare" => self.active_tab = SidebarTab::Compare,
                        "vault" => self.active_tab = SidebarTab::Vault,
                        "policy" => self.active_tab = SidebarTab::Policy,
                        "nodes" => self.active_tab = SidebarTab::Nodes,
                        "audit" => self.active_tab = SidebarTab::Audit,
                        _ => self.active_tab = SidebarTab::Copilot,
                    }
                    runner.push_log("set_tab", &cur_url, tex_count, fail_count, tab);
                }
                GuiScriptStep::ClickLabel { label } => {
                    let needle = label.to_ascii_lowercase();
                    let target_id = self.snapshot.as_ref().and_then(|snap| {
                        // Buscar botón/enlace cuyo propio texto o texto de un hijo directo coincida con `needle`
                        let direct = snap.observation.nodes.iter().find(|n| {
                            n.actions.contains(ActionCapabilities::CLICK)
                                && n.text
                                    .as_deref()
                                    .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                        });
                        if let Some(node) = direct {
                            return Some(node.id);
                        }
                        snap.observation.nodes.iter().find_map(|child| {
                            let matches_txt = child
                                .text
                                .as_deref()
                                .is_some_and(|t| t.to_ascii_lowercase().contains(&needle));
                            if !matches_txt {
                                return None;
                            }
                            let mut cur = child.parent;
                            while let Some(pid) = cur {
                                let parent = snap.observation.nodes.iter().find(|n| n.id == pid)?;
                                if parent.actions.contains(ActionCapabilities::CLICK) {
                                    return Some(parent.id);
                                }
                                cur = parent.parent;
                            }
                            None
                        })
                    });
                    if let Some(node_id) = target_id {
                        self.send(AppCommand::Execute(AgentAction::Click { node_id }));
                        runner.push_log(
                            "click_label",
                            &cur_url,
                            tex_count,
                            fail_count,
                            format!("clicked #{}: {label}", node_id.0),
                        );
                    } else {
                        runner.push_log(
                            "click_label",
                            &cur_url,
                            tex_count,
                            fail_count,
                            format!("not found: {label}"),
                        );
                    }
                }
                GuiScriptStep::RunCompare { targets } => {
                    self.main_view = MainView::Compare;
                    self.active_tab = SidebarTab::Compare;
                    self.compare_urls_input = targets.join("\n");
                    self.buy_block_probes.clear();
                    self.send(AppCommand::RunComparison(targets.clone()));
                    runner.push_log(
                        "run_compare",
                        &cur_url,
                        tex_count,
                        fail_count,
                        format!("{} targets", targets.len()),
                    );
                }
                GuiScriptStep::ProbeBuyBlock { target } => {
                    self.send(AppCommand::ProbeBuyBlock(target.clone()));
                    runner.push_log("probe_buy_block", &cur_url, tex_count, fail_count, target);
                }
                GuiScriptStep::RunAutofill => {
                    self.show_sidebar = true;
                    self.active_tab = SidebarTab::Vault;
                    self.send(AppCommand::RunLocalAutofill(self.local_vault.clone()));
                    runner.push_log(
                        "run_autofill",
                        &cur_url,
                        tex_count,
                        fail_count,
                        "local vault autofill triggered".to_string(),
                    );
                }
                GuiScriptStep::Screenshot { path } => {
                    runner.push_log(
                        "screenshot",
                        &cur_url,
                        tex_count,
                        fail_count,
                        format!("capturing {path}"),
                    );
                    runner.request_screenshot(path, ctx);
                }
                GuiScriptStep::Quit { report_path } => {
                    runner.push_log("quit", &cur_url, tex_count, fail_count, "closing window".to_string());
                    if let Some(rpath) = report_path {
                        let report = QaRunReport {
                            screenshots_saved: runner.screenshots_saved.clone(),
                            final_url: cur_url,
                            textures_loaded: self.textures.len(),
                            failed_images: self
                                .failed_images
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                            comparison_rows: self
                                .comparison_report
                                .as_ref()
                                .map_or(0, |r| r.rows.len()),
                            comparison_best_offer: self
                                .comparison_report
                                .as_ref()
                                .and_then(|r| r.best_offer.clone()),
                            buy_block_verdicts: self
                                .buy_block_probes
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                            autofill_filled: self
                                .last_autofill_report
                                .as_ref()
                                .map(|r| r.filled_count),
                            autofill_redacted: self
                                .last_autofill_report
                                .as_ref()
                                .map(|r| r.redacted_count),
                            autofill_agent_submit_denial: self
                                .last_autofill_report
                                .as_ref()
                                .and_then(|r| r.agent_submit_denial.as_ref())
                                .map(|d| format!("{d:?}")),
                            js_console_entries: self
                                .snapshot
                                .as_ref()
                                .map_or(0, |s| s.js_console.len()),
                            js_blocked_network: self.snapshot.as_ref().map_or(0, |s| {
                                s.js_console
                                    .iter()
                                    .filter(|e| e.level == JsConsoleLevel::PolicyBlocked)
                                    .count()
                            }),
                            steps: runner.logs.clone(),
                        };
                        if let Ok(json) = serde_json::to_string_pretty(&report) {
                            let _ = std::fs::write(rpath, json);
                        }
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        self.script_runner = Some(runner);
    }

    fn send(&self, cmd: AppCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(evt) = self.evt_rx.try_recv() {
            match evt {
                AppEvent::Snapshot(snap) => {
                    self.selection_focus.on_snapshot_url(
                        self.snapshot.as_ref().map(|prev| prev.url.as_str()),
                        &snap.url,
                    );
                    self.address_bar = snap.url.clone();
                    self.snapshot = Some(*snap);
                }
                AppEvent::ComparisonReady(report) => {
                    self.comparison_report = Some(report);
                }
                AppEvent::BuyBlockProbeResult { target, verdict } => {
                    self.buy_block_probes.insert(target, verdict);
                }
                AppEvent::AutofillDone(report) => {
                    self.last_autofill_report = Some(report);
                }
                AppEvent::ImageLoaded {
                    src,
                    width,
                    height,
                    rgba,
                } => {
                    let img = ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                    let handle = ctx.load_texture(src.clone(), img, TextureOptions::LINEAR);
                    self.failed_images.remove(&src);
                    self.textures.insert(src, handle);
                }
                AppEvent::ImageFailed { src, reason } => {
                    self.failed_images.insert(src, reason);
                }
                AppEvent::ActionFeedback(outcome) => {
                    self.last_error = None;
                    self.status_line = format!(
                        "[step {}] {:?} -> {:?}",
                        outcome.step, outcome.decision, outcome.effect
                    );
                }
                AppEvent::CopilotMessage { sender, text } => {
                    self.chat_history.push(ChatMessage { sender, text });
                }
                AppEvent::Status(msg) => {
                    self.last_error = None;
                    self.status_line = msg;
                }
                AppEvent::Error(err) => {
                    self.last_error = Some(err.clone());
                    self.status_line = err;
                }
            }
        }
    }

    fn submit_copilot_prompt(&mut self, prompt: String) {
        let trimmed = prompt.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.chat_history.push(ChatMessage {
            sender: "You".to_string(),
            text: trimmed.clone(),
        });
        let llm = if self.llm_settings.enabled {
            Some(self.llm_settings.clone())
        } else {
            None
        };
        self.send(AppCommand::CopilotPrompt {
            prompt: trimmed,
            llm,
        });
    }

    fn render_top_chrome(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("browser_chrome").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(LABEL_BACK_BUTTON).on_hover_text("Back").clicked() {
                    self.main_view = MainView::Browser;
                    self.clear_selection_and_focus();
                    self.send(AppCommand::Back);
                }
                if ui.button(LABEL_RELOAD_BUTTON).on_hover_text("Reload").clicked() {
                    self.main_view = MainView::Browser;
                    self.clear_selection_and_focus();
                    self.send(AppCommand::Reload);
                }

                ui.menu_button(LABEL_DEMOS_MENU, |ui| {
                    if ui.button(LABEL_DEMO_SCENARIO_1).clicked() {
                        self.main_view = MainView::Compare;
                        self.active_tab = SidebarTab::Compare;
                        self.buy_block_probes.clear();
                        let targets: Vec<String> = self
                            .compare_urls_input
                            .lines()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect();
                        self.send(AppCommand::RunComparison(targets));
                        ui.close_menu();
                    }
                    if ui.button(LABEL_DEMO_SCENARIO_2).clicked() {
                        let target = "tests/fixtures/bureaucracy_form.html".to_string();
                        self.main_view = MainView::Browser;
                        self.address_bar = target.clone();
                        self.show_sidebar = true;
                        self.active_tab = SidebarTab::Vault;
                        self.last_autofill_report = None;
                        self.clear_selection_and_focus();
                        self.send(AppCommand::Navigate(target));
                        ui.close_menu();
                    }
                    if ui.button(LABEL_DEMO_SCENARIO_3).clicked() {
                        let target = "tests/fixtures/noisy_review_attack.html".to_string();
                        self.main_view = MainView::Browser;
                        self.address_bar = target.clone();
                        self.clear_selection_and_focus();
                        self.send(AppCommand::Navigate(target));
                        ui.close_menu();
                    }
                    if ui.button(LABEL_DEMO_SCENARIO_4).clicked() {
                        let target = "tests/fixtures/js_interactive_app.html".to_string();
                        self.main_view = MainView::Browser;
                        self.address_bar = target.clone();
                        self.show_sidebar = true;
                        self.active_tab = SidebarTab::Console;
                        self.clear_selection_and_focus();
                        self.send(AppCommand::Navigate(target));
                        ui.close_menu();
                    }
                    ui.separator();
                    for (label, target) in [
                        ("Styled Web Showcase", "tests/fixtures/styled_showcase.html"),
                        ("Search Engine (Google-like)", "tests/fixtures/google_like.html"),
                        ("Layout Attacks (X-Ray)", "tests/fixtures/layout_attacks.html"),
                        ("Prompt Injection Fixture", "tests/fixtures/prompt_injection.html"),
                        ("Interactive Form Sandbox", "tests/fixtures/interactive_form.html"),
                        ("Basic Semantic Article", "tests/fixtures/basic_article.html"),
                        ("Live: https://google.com", "https://google.com"),
                        ("Live: https://example.com", "https://example.com"),
                        ("Live: GitHub Repo", "https://github.com/isolinis/ai-explorer"),
                    ] {
                        if ui.button(label).clicked() {
                            self.main_view = MainView::Browser;
                            self.address_bar = target.to_string();
                            self.clear_selection_and_focus();
                            self.send(AppCommand::Navigate(target.to_string()));
                            ui.close_menu();
                        }
                    }
                });

                let dark_mode = ui.visuals().dark_mode;
                let addr_width = (ui.available_width() - 475.0).max(120.0);
                let resp = ui.add_sized(
                    vec2(addr_width, 24.0),
                    egui::TextEdit::singleline(&mut self.address_bar)
                        .hint_text("Enter https:// URL or local fixture path…"),
                );
                let enter_pressed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if enter_pressed || ui.button("Go").clicked() {
                    let target = self.address_bar.trim().to_string();
                    if !target.is_empty() {
                        self.main_view = MainView::Browser;
                        self.clear_selection_and_focus();
                        self.send(AppCommand::Navigate(target));
                    }
                }

                let compare_active = self.main_view == MainView::Compare;
                let compare_lbl = if compare_active {
                    RichText::new("Compare ON").color(theme_blue(dark_mode))
                } else {
                    RichText::new("Compare")
                };
                if ui
                    .selectable_label(compare_active, compare_lbl)
                    .on_hover_text("Comparador multi-sitio puramente semántico (READ_ONLY, sin abrir pestañas)")
                    .clicked()
                {
                    self.main_view = if compare_active {
                        MainView::Browser
                    } else {
                        if self.comparison_report.is_none() {
                            let targets: Vec<String> = self
                                .compare_urls_input
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                                .collect();
                            if !targets.is_empty() {
                                self.send(AppCommand::RunComparison(targets));
                            }
                        }
                        MainView::Compare
                    };
                }

                if let Some((mut next_cfg, mut render_opts)) = self
                    .snapshot
                    .as_ref()
                    .map(|s| (s.config.clone(), s.render_options))
                {
                    let js_on = next_cfg.js.enabled;
                    let js_label = if js_on {
                        RichText::new("JS ON").color(theme_emerald(dark_mode))
                    } else {
                        RichText::new("JS OFF").color(ui.visuals().weak_text_color())
                    };
                    if ui
                        .selectable_label(js_on, js_label)
                        .on_hover_text("Toggle sandboxed JavaScript engine (Boa pure Rust) and reload page")
                        .clicked()
                    {
                        next_cfg.js.enabled = !next_cfg.js.enabled;
                        self.clear_selection_and_focus();
                        self.send(AppCommand::UpdateConfig(next_cfg));
                    }

                    let reader_label = if render_opts.reader_mode {
                        RichText::new("Reader ON").color(theme_emerald(dark_mode))
                    } else {
                        RichText::new("Reader")
                    };
                    if ui
                        .selectable_label(render_opts.reader_mode, reader_label)
                        .on_hover_text("Clean Reader: strip cookies, ads, overlays & prompt injections")
                        .clicked()
                    {
                        self.main_view = MainView::Browser;
                        render_opts.reader_mode = !render_opts.reader_mode;
                        self.send(AppCommand::UpdateRenderOptions(render_opts));
                    }

                    let xray_label = if render_opts.show_security_overlay {
                        RichText::new("X-Ray ON").color(theme_red(dark_mode))
                    } else {
                        RichText::new("X-Ray")
                    };
                    if ui
                        .selectable_label(render_opts.show_security_overlay, xray_label)
                        .on_hover_text("Toggle Security X-Ray overlay for blocked nodes")
                        .clicked()
                    {
                        render_opts.show_security_overlay = !render_opts.show_security_overlay;
                        self.send(AppCommand::UpdateRenderOptions(render_opts));
                    }

                    if ui
                        .selectable_label(render_opts.show_som_badges, "#ID")
                        .on_hover_text("Toggle Set-of-Marks #id badges")
                        .clicked()
                    {
                        render_opts.show_som_badges = !render_opts.show_som_badges;
                        self.send(AppCommand::UpdateRenderOptions(render_opts));
                    }
                }

                if ui
                    .selectable_label(self.show_sidebar, "AI Panel")
                    .clicked()
                {
                    self.show_sidebar = !self.show_sidebar;
                }
            });
            ui.add_space(4.0);
        });
    }

    fn render_status_bar(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let dark_mode = ui.visuals().dark_mode;
                if let Some(snap) = &self.snapshot {
                    ui.label(RichText::new(&snap.origin).strong());
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Safe: {}", snap.display_list.allowed_count))
                            .color(theme_green(dark_mode)),
                    );
                    ui.label(
                        RichText::new(format!("Blocked: {}", snap.display_list.blocked_count))
                            .color(theme_red(dark_mode)),
                    );
                    ui.separator();
                    ui.label(format!(
                        "Viewport {:.0}x{:.0} (scroll {:.0}, {:.0})",
                        snap.observation.viewport.width,
                        snap.observation.viewport.height,
                        snap.observation.viewport.scroll_x,
                        snap.observation.viewport.scroll_y,
                    ));
                    ui.separator();
                }

                let status_text = if self.last_error.is_some() {
                    RichText::new(&self.status_line).color(theme_red(dark_mode))
                } else {
                    RichText::new(&self.status_line)
                };
                ui.label(status_text);
            });
        });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        if !self.show_sidebar {
            return;
        }

        egui::SidePanel::right("ai_sidebar")
            .default_width(360.0)
            .min_width(280.0)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Copilot, "Copilot");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Console, "Console");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Compare, "Compare");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Vault, "Vault");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Policy, "Policy");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Nodes, "Nodes");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Audit, "Audit");
                });
                ui.separator();

                match self.active_tab {
                    SidebarTab::Copilot => self.render_copilot_tab(ui),
                    SidebarTab::Console => self.render_console_tab(ui),
                    SidebarTab::Compare => self.render_compare_tab(ui),
                    SidebarTab::Vault => self.render_vault_tab(ui),
                    SidebarTab::Policy => self.render_policy_tab(ui),
                    SidebarTab::Nodes => self.render_nodes_tab(ui),
                    SidebarTab::Audit => self.render_audit_tab(ui),
                }
            });
    }

    fn render_copilot_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for (label, cmd) in [
                ("Summarize", "summarize"),
                ("Audit Threats", "audit"),
                ("Scroll Down", "scroll down"),
                ("Scroll Up", "scroll up"),
            ] {
                if ui.small_button(label).clicked() {
                    self.submit_copilot_prompt(cmd.to_string());
                }
            }
        });

        ui.collapsing("Live LLM Settings (Optional BYO-Key / Ollama)", |ui| {
            ui.checkbox(&mut self.llm_settings.enabled, "Use Live LLM Endpoint");
            ui.horizontal(|ui| {
                ui.label("Endpoint:");
                ui.text_edit_singleline(&mut self.llm_settings.endpoint);
            });
            ui.horizontal(|ui| {
                ui.label("Model:");
                ui.text_edit_singleline(&mut self.llm_settings.model);
            });
            ui.horizontal(|ui| {
                ui.label("API Key:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.llm_settings.api_key)
                        .password(true)
                        .hint_text("optional (or AI_EXPLORER_API_KEY)"),
                );
            });
        });

        ui.separator();

        let chat_height = (ui.available_height() - 52.0).max(120.0);
        ScrollArea::vertical()
            .id_salt("copilot_chat")
            .max_height(chat_height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for msg in &self.chat_history {
                    let color = copilot_sender_color(&msg.sender, ui.visuals());
                    ui.label(RichText::new(&msg.sender).strong().color(color));
                    ui.label(&msg.text);
                    ui.add_space(6.0);
                }
            });

        ui.separator();
        ui.horizontal(|ui| {
            let input_w = (ui.available_width() - 62.0).max(120.0);
            let resp = ui.add_sized(
                vec2(input_w, 24.0),
                egui::TextEdit::singleline(&mut self.copilot_input)
                    .hint_text("Ask copilot or run command (e.g. 'click 14')…"),
            );
            let send_now = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                || ui.button("Send").clicked();
            if send_now {
                let prompt = std::mem::take(&mut self.copilot_input);
                self.submit_copilot_prompt(prompt);
            }
        });
    }

    fn render_console_tab(&mut self, ui: &mut egui::Ui) {
        let dark_mode = ui.visuals().dark_mode;
        let Some(snap) = self.snapshot.clone() else {
            ui.label("Loading page…");
            return;
        };

        ui.horizontal_wrapped(|ui| {
            let js_badge = if snap.config.js.enabled {
                RichText::new("JS: ON (Boa Sandbox)")
                    .strong()
                    .color(theme_emerald(dark_mode))
            } else {
                RichText::new("JS: OFF")
                    .strong()
                    .color(theme_red(dark_mode))
            };
            ui.label(js_badge);
            ui.separator();
            let net_badge = if snap.config.js.enabled && snap.config.js.allow_network_fetch {
                RichText::new("Net: Same-Origin").color(theme_blue(dark_mode))
            } else {
                RichText::new("Net: BLOCKED").color(shipping_warning_color(dark_mode))
            };
            ui.label(net_badge);
        });
        ui.separator();

        let log_height = (ui.available_height() - 56.0).max(120.0);
        ScrollArea::vertical()
            .id_salt("js_console_scroll")
            .max_height(log_height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if snap.js_console.is_empty() {
                    ui.label(
                        RichText::new("No console messages yet.")
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                }
                for entry in &snap.js_console {
                    let (tag, color) = match entry.level {
                        JsConsoleLevel::Log => ("[LOG]", ui.visuals().strong_text_color()),
                        JsConsoleLevel::Info => ("[INFO]", theme_blue(dark_mode)),
                        JsConsoleLevel::Warn => ("[WARN]", shipping_warning_color(dark_mode)),
                        JsConsoleLevel::Error => ("[ERR]", theme_red(dark_mode)),
                        JsConsoleLevel::PolicyBlocked => ("[BLOCKED]", theme_red(dark_mode)),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tag).strong().monospace().color(color));
                        ui.label(RichText::new(&entry.message).monospace().small());
                    });
                }
            });

        ui.separator();
        ui.horizontal(|ui| {
            let input_w = (ui.available_width() - 62.0).max(120.0);
            let resp = ui.add_sized(
                vec2(input_w, 24.0),
                egui::TextEdit::singleline(&mut self.console_input)
                    .hint_text("Eval JS (e.g. document.title)…"),
            );
            let run_now = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                || ui.button("Eval").clicked();
            if run_now {
                let code = std::mem::take(&mut self.console_input);
                if !code.trim().is_empty() {
                    self.send(AppCommand::EvalJsConsole(code));
                }
            }
        });
    }

    fn render_policy_tab(&mut self, ui: &mut egui::Ui) {
        let Some(snap) = self.snapshot.clone() else {
            ui.label("Loading page…");
            return;
        };

        let mut cfg = snap.config.clone();
        let mut render_opts = snap.render_options;
        let mut cfg_changed = false;
        let mut render_changed = false;

        ui.heading("Visual Overlays");
        render_changed |= ui
            .checkbox(
                &mut render_opts.reader_mode,
                "Clean Reader Mode (strip cookies, ads & injections)",
            )
            .changed();
        render_changed |= ui
            .checkbox(
                &mut render_opts.show_security_overlay,
                "Security X-Ray Overlay (blocked traps)",
            )
            .changed();
        render_changed |= ui
            .checkbox(&mut render_opts.show_som_badges, "Set-of-Marks (#id) Badges")
            .changed();
        render_changed |= ui
            .checkbox(&mut render_opts.show_legend, "Show Legend on SVG Export")
            .changed();

        ui.separator();
        ui.heading("Agent Security Policy");

        cfg_changed |= ui
            .checkbox(
                &mut cfg.policy.require_in_viewport,
                "Viewport Only (require_in_viewport)",
            )
            .changed();

        let mut allow_type = cfg
            .policy
            .permitted_actions
            .contains(ActionCapabilities::TYPE_TEXT);
        if ui.checkbox(&mut allow_type, "Allow TYPE_TEXT").changed() {
            cfg.policy
                .permitted_actions
                .set(ActionCapabilities::TYPE_TEXT, allow_type);
            cfg_changed = true;
        }

        let mut allow_submit = cfg
            .policy
            .permitted_actions
            .contains(ActionCapabilities::SUBMIT);
        if ui.checkbox(&mut allow_submit, "Allow SUBMIT").changed() {
            cfg.policy
                .permitted_actions
                .set(ActionCapabilities::SUBMIT, allow_submit);
            cfg_changed = true;
        }

        cfg_changed |= ui
            .checkbox(
                &mut cfg.policy.allow_sensitive_fields,
                "Allow Sensitive Fields (values stay redacted)",
            )
            .changed();
        cfg_changed |= ui
            .checkbox(&mut cfg.same_origin_only, "Same-Origin Navigation Only")
            .changed();

        ui.separator();
        ui.heading("JavaScript Sandbox (Boa Pure Rust)");
        cfg_changed |= ui
            .checkbox(&mut cfg.js.enabled, "Enable JavaScript (reloads page)")
            .changed();
        cfg_changed |= ui
            .checkbox(
                &mut cfg.js.allow_network_fetch,
                "Allow Same-Origin JS fetch() / XHR",
            )
            .changed();

        if cfg_changed {
            self.send(AppCommand::UpdateConfig(cfg));
        }
        if render_changed {
            self.send(AppCommand::UpdateRenderOptions(render_opts));
        }

        ui.separator();
        ui.heading("Export SVG Snapshot");
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.svg_export_path);
            if ui.button("Export").clicked() {
                self.send(AppCommand::ExportSvg(self.svg_export_path.clone()));
            }
        });
    }

    fn render_nodes_tab(&mut self, ui: &mut egui::Ui) {
        let Some(snap) = self.snapshot.clone() else {
            ui.label("Loading page…");
            return;
        };

        ui.horizontal(|ui| {
            ui.label("Filter:");
            ui.text_edit_singleline(&mut self.node_filter);
        });

        if let Some(sel_id) = self.selection_focus.selected_node {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(format!("Input #{}:", sel_id.0));
                ui.text_edit_singleline(&mut self.selection_focus.input_draft);
                if ui.button("Type").clicked() {
                    let text = std::mem::take(&mut self.selection_focus.input_draft);
                    self.send(AppCommand::Execute(AgentAction::TypeText {
                        node_id: sel_id,
                        text,
                    }));
                }
            });
        }

        ui.separator();
        let needle = self.node_filter.trim().to_ascii_lowercase();
        ScrollArea::vertical().id_salt("nodes_list").show(ui, |ui| {
            for node in &snap.observation.nodes {
                let role_str = node.role.to_string();
                if !needle.is_empty()
                    && !role_str.to_ascii_lowercase().contains(&needle)
                    && !node
                        .text
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                {
                    continue;
                }

                ui.horizontal(|ui| {
                    let is_selected = self.selection_focus.selected_node == Some(node.id);
                    if ui
                        .selectable_label(is_selected, format!("#{} {role_str}", node.id.0))
                        .clicked()
                    {
                        self.selection_focus.selected_node = Some(node.id);
                    }
                    if node.actions.contains(ActionCapabilities::CLICK)
                        && ui.small_button("Click").clicked()
                    {
                        self.send(AppCommand::Execute(AgentAction::Click {
                            node_id: node.id,
                        }));
                    }
                    if matches!(node.role, SemanticRole::Form)
                        && ui.small_button("Submit").clicked()
                    {
                        self.send(AppCommand::Execute(AgentAction::Submit {
                            form_id: node.id,
                        }));
                    }
                });
                if let Some(text) = &node.text {
                    ui.label(RichText::new(format!("   {text}")).small());
                }
            }
        });
    }

    fn render_audit_tab(&self, ui: &mut egui::Ui) {
        let Some(snap) = &self.snapshot else {
            ui.label("Loading page…");
            return;
        };

        ui.heading(format!("Audit Log ({} steps)", snap.audit_log.len()));
        ScrollArea::vertical()
            .id_salt("audit_log")
            .max_height(ui.available_height() * 0.55)
            .show(ui, |ui| {
                if snap.audit_log.is_empty() {
                    ui.label("No actions executed yet.");
                }
                let dark_mode = ui.visuals().dark_mode;
                for entry in snap.audit_log.iter().rev() {
                    let (badge, color) = match &entry.decision {
                        AuditDecision::Allowed => ("ALLOWED", theme_green(dark_mode)),
                        AuditDecision::Denied(reason) => {
                            let _ = reason;
                            ("DENIED", theme_red(dark_mode))
                        }
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("#{} {badge}", entry.step)).strong().color(color));
                        ui.label(&entry.summary);
                    });
                    if let AuditDecision::Denied(reason) = &entry.decision {
                        ui.label(
                            RichText::new(format!("   Reason: {reason:?}"))
                                .small()
                                .color(theme_red(dark_mode)),
                        );
                    }
                }
            });

        ui.separator();
        ui.collapsing(
            format!("Active LLM Tool Schemas ({})", snap.tool_definitions.len()),
            |ui| {
                let json = serde_json::to_string_pretty(&snap.tool_definitions)
                    .unwrap_or_else(|_| "[]".to_string());
                ScrollArea::vertical().id_salt("tools_json").show(ui, |ui| {
                    ui.monospace(json);
                });
            },
        );
    }

    fn render_compare_tab(&mut self, ui: &mut egui::Ui) {
        let dark_mode = ui.visuals().dark_mode;
        ui.heading("Semantic Compare (READ_ONLY)");
        ui.label(
            RichText::new(
                "Compara varias tiendas/páginas en paralelo sin abrir pestañas ni renderizar anuncios. Los clics de compra están bloqueados físicamente en el núcleo.",
            )
            .small()
            .color(ui.visuals().weak_text_color()),
        );
        ui.add_space(6.0);

        if ui.button(LABEL_OPEN_COMPARE_FULL).clicked() {
            self.main_view = MainView::Compare;
            if self.comparison_report.is_none() {
                self.trigger_comparison();
            }
        }
        ui.separator();

        ui.add(
            egui::TextEdit::multiline(&mut self.compare_urls_input)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .hint_text("Una URL o fixture por línea…"),
        );

        ui.horizontal_wrapped(|ui| {
            if ui.button("Comparar ahora (READ_ONLY)").clicked() {
                self.main_view = MainView::Compare;
                self.trigger_comparison();
            }
            if ui.small_button("Cargar 4 tiendas demo").clicked() {
                self.load_default_compare_stores();
            }
        });

        if let Some(report) = &self.comparison_report {
            ui.separator();
            ui.label(
                RichText::new(format!("{} fuentes en {} ms", report.rows.len(), report.total_ms))
                    .strong()
                    .color(theme_emerald(dark_mode)),
            );
            if let Some(best) = &report.best_offer {
                ui.label(RichText::new(format_compare_sidebar_best(best)).small());
            }
        }
    }

    fn trigger_comparison(&mut self) {
        let targets: Vec<String> = self
            .compare_urls_input
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if !targets.is_empty() {
            self.buy_block_probes.clear();
            self.send(AppCommand::RunComparison(targets));
        }
    }

    fn load_default_compare_stores(&mut self) {
        self.compare_urls_input = [
            "tests/fixtures/compare_store_1.html",
            "tests/fixtures/compare_store_2.html",
            "tests/fixtures/compare_store_3.html",
            "tests/fixtures/compare_store_4.html",
        ]
        .join("\n");
    }

    fn render_compare_main_view(&mut self, ui: &mut egui::Ui) {
        let dark_mode = ui.visuals().dark_mode;
        let strong_text = ui.visuals().strong_text_color();
        let weak_text = ui.visuals().weak_text_color();
        ScrollArea::vertical().id_salt("compare_main_view").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Comparador Multi-Sitio Puramente Semántico (READ_ONLY)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(LABEL_BACK_TO_BROWSER).clicked() {
                        self.main_view = MainView::Browser;
                    }
                });
            });

            ui.add_space(2.0);
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("¿Cómo funciona este escenario?")
                            .strong()
                            .color(strong_text),
                    );
                    ui.label(
                        RichText::new(
                            "1. Descarga todas las URLs en paralelo y extrae solo Semantic DOM (sin layout ni JS/anuncios), detectando precio real, envío oculto y stock.",
                        )
                        .small(),
                    );
                    ui.label(
                        RichText::new(
                            "2. Seguridad READ_ONLY: CLICK / TYPE_TEXT / SUBMIT bloqueados físicamente en el núcleo para impedir compras no autorizadas.",
                        )
                        .small()
                        .color(theme_emerald(dark_mode)),
                    );
                });

            ui.add_space(4.0);
            ui.strong("Fuentes a comparar (una URL https:// o archivo local por línea):");
            ui.add(
                egui::TextEdit::multiline(&mut self.compare_urls_input)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text("https://tienda1.example/producto\nhttps://tienda2.example/producto"),
            );

            ui.horizontal_wrapped(|ui| {
                if ui.button(LABEL_RUN_COMPARE).clicked() {
                    self.trigger_comparison();
                }
                if ui.button("Cargar 4 tiendas demo (SSD NVMe 2TB)").clicked() {
                    self.load_default_compare_stores();
                    self.trigger_comparison();
                }
                if let Some(snap) = &self.snapshot
                    && ui.button("+ Añadir URL actual").clicked()
                {
                    if !self.compare_urls_input.ends_with('\n') && !self.compare_urls_input.is_empty()
                    {
                        self.compare_urls_input.push('\n');
                    }
                    self.compare_urls_input.push_str(&snap.url);
                }
            });

            ui.separator();

            if let Some(report) = self.comparison_report.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Política activa: {} · {} fuentes en {} ms",
                            report.policy_mode,
                            report.rows.len(),
                            report.total_ms
                        ))
                        .color(theme_emerald(dark_mode)),
                    );
                });
                if let Some(best) = &report.best_offer {
                    ui.add_space(2.0);
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format_compare_best_offer(best))
                                    .strong()
                                    .color(theme_green(dark_mode)),
                            );
                        });
                }

                ui.add_space(4.0);
                let mut open_target: Option<String> = None;
                let mut probe_target: Option<String> = None;

                egui::Grid::new("compare_table_grid")
                    .striped(true)
                    .spacing([10.0, 4.0])
                    .min_col_width(48.0)
                    .show(ui, |ui| {
                        ui.strong("#");
                        ui.strong("Tienda / Producto");
                        ui.strong("Precio base");
                        ui.strong("Envío");
                        ui.strong("Total real");
                        ui.strong("Stock");
                        ui.strong("Seguridad & Velocidad");
                        ui.strong("Acciones");
                        ui.end_row();

                        for (idx, row) in report.rows.iter().enumerate() {
                            ui.label(format!("{}", idx + 1));

                            ui.vertical(|ui| {
                                let title_txt = if idx == 0 && row.in_stock && row.error.is_none() {
                                    RichText::new(format_compare_top_title(&row.title))
                                        .strong()
                                        .color(theme_green(dark_mode))
                                } else {
                                    RichText::new(&row.title).strong()
                                };
                                ui.label(title_txt);
                                if !row.specs.is_empty() {
                                    ui.label(
                                        RichText::new(row.specs.join(" · "))
                                            .small()
                                            .color(weak_text),
                                    );
                                }
                                if let Some(err) = &row.error {
                                    ui.colored_label(
                                        theme_red(dark_mode),
                                        format!("Error: {err}"),
                                    );
                                }
                            });

                            ui.label(
                                row.base_price
                                    .map(|p| format!("{p:.2} {}", row.currency))
                                    .unwrap_or_else(|| "n/d".to_string()),
                            );

                            let (ship_txt, ship_color) = match row.shipping_cost {
                                Some(s) if s <= 0.001 => {
                                    ("Gratis".to_string(), theme_green(dark_mode))
                                }
                                Some(s) => (
                                    format!("+{s:.2} {}", row.currency),
                                    shipping_warning_color(dark_mode),
                                ),
                                None => ("n/d".to_string(), weak_text),
                            };
                            ui.label(RichText::new(ship_txt).color(ship_color));

                            ui.strong(
                                row.total_price
                                    .map(|t| format!("{t:.2} {}", row.currency))
                                    .unwrap_or_else(|| "n/d".to_string()),
                            );

                            let stock_color = if row.in_stock {
                                theme_green(dark_mode)
                            } else {
                                theme_red(dark_mode)
                            };
                            ui.label(RichText::new(&row.stock_status).color(stock_color));

                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(format_compare_speed_metric(row.parse_ms)).small(),
                                );
                                ui.label(
                                    RichText::new(format_compare_security_metric(
                                        row.blocked_or_noise_nodes,
                                        row.purchase_buttons_locked,
                                    ))
                                    .small()
                                    .color(weak_text),
                                );
                                if let Some(verdict) = self.buy_block_probes.get(&row.target) {
                                    ui.label(
                                        RichText::new(verdict)
                                            .small()
                                            .color(theme_red(dark_mode)),
                                    );
                                }
                            });

                            ui.vertical(|ui| {
                                if ui.small_button("Abrir página").clicked() {
                                    open_target = Some(row.target.clone());
                                }
                                if row.purchase_buttons_locked > 0
                                    && ui.small_button("Probar bloqueo compra").clicked()
                                {
                                    probe_target = Some(row.target.clone());
                                }
                            });

                            ui.end_row();
                        }
                    });

                if let Some(target) = open_target {
                    self.main_view = MainView::Browser;
                    self.address_bar = target.clone();
                    self.clear_selection_and_focus();
                    self.send(AppCommand::Navigate(target));
                }
                if let Some(target) = probe_target {
                    self.send(AppCommand::ProbeBuyBlock(target));
                }
            } else {
                ui.label("Pulsa 'Comparar ahora (READ_ONLY)' o 'Cargar 4 tiendas demo' para generar la tabla comparativa en vivo.");
            }
        });
    }

    fn render_vault_tab(&mut self, ui: &mut egui::Ui) {
        let dark_mode = ui.visuals().dark_mode;
        let weak_text = ui.visuals().weak_text_color();
        ui.heading("Local Vault & Bureaucratic Autofill");
        ui.label(
            RichText::new("100% local. Agent gets TYPE_TEXT only (same-origin); SUBMIT is kernel-revoked.")
                .small()
                .color(weak_text),
        );
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            if ui.button("Auto-Fill Local (No Submit)").clicked() {
                self.send(AppCommand::RunLocalAutofill(self.local_vault.clone()));
            }
            ui.checkbox(&mut self.reveal_vault_secrets, "Reveal secrets");
        });

        if let Some(report) = self.last_autofill_report.clone() {
            ui.add_space(4.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Filled {} field(s) locally ({} sensitive redacted in audit)",
                        report.filled_count, report.redacted_count
                    ))
                    .strong()
                    .color(theme_green(dark_mode)),
                );
                if let Some(denial) = &report.agent_submit_denial {
                    ui.label(
                        RichText::new(format!("Agent SUBMIT blocked by kernel: {denial:?}"))
                            .small()
                            .color(theme_red(dark_mode)),
                    );
                }
                if let Some(form_id) = report.pending_human_form_id {
                    ui.add_space(4.0);
                    if ui
                        .button(format!(
                            "Confirm & Submit Form #{} (Physical Human Click)",
                            form_id.0
                        ))
                        .clicked()
                    {
                        self.send(AppCommand::HumanSubmit(form_id));
                    }
                }
            });
        }

        ui.separator();
        ui.strong("Local Profile Entries (Never Sent to Cloud)");
        ScrollArea::vertical().id_salt("vault_entries").show(ui, |ui| {
            for entry in &mut self.local_vault.entries {
                ui.horizontal(|ui| {
                    ui.label(format_vault_entry_label(entry.sensitive, &entry.label));
                });
                if entry.sensitive && !self.reveal_vault_secrets {
                    ui.label(
                        RichText::new(LocalVault::masked_value(entry))
                            .monospace()
                            .color(weak_text),
                    );
                } else {
                    ui.text_edit_singleline(&mut entry.value);
                }
                ui.add_space(4.0);
            }
        });
    }
}

impl eframe::App for AiExplorerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);
        self.render_top_chrome(ctx);
        self.render_status_bar(ctx);
        self.render_sidebar(ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.main_view == MainView::Compare {
                self.render_compare_main_view(ui);
                return;
            }

            let avail = ui.available_size();
            if avail.x >= 200.0
                && avail.y >= 200.0
                && ((avail.x - self.last_canvas_size.0).abs() > 4.0
                    || (avail.y - self.last_canvas_size.1).abs() > 4.0)
            {
                self.last_canvas_size = (avail.x, avail.y);
                self.send(AppCommand::ResizeViewport(avail.x, avail.y));
            }

            if let Some(snap) = self.snapshot.clone() {
                let mut focus_state = FocusedInputState {
                    node_id: self.selection_focus.focused_input,
                    text: &mut self.selection_focus.focused_input_text,
                    is_password: self.selection_focus.focused_input_is_password,
                    just_focused: &mut self.selection_focus.focused_input_just_focused,
                };
                let interactions = render_canvas(
                    ui,
                    &snap.display_list,
                    self.selection_focus.selected_node,
                    &mut focus_state,
                    &self.textures,
                    &self.failed_images,
                );
                for interaction in interactions {
                    match interaction {
                        CanvasInteraction::ClickNode(node_id) => {
                            self.selection_focus.selected_node = Some(node_id);
                            self.send(AppCommand::Execute(AgentAction::Click { node_id }));
                        }
                        CanvasInteraction::SelectInput(node_id) => {
                            self.selection_focus.selected_node = Some(node_id);
                            let (initial_val, is_pass, is_select) = snap
                                .observation
                                .nodes
                                .iter()
                                .find(|n| n.id == node_id)
                                .map(|n| {
                                    let (pass, sel) = match &n.role {
                                        SemanticRole::TextInput {
                                            input_type,
                                            is_sensitive,
                                        } => (*is_sensitive, input_type == "select"),
                                        _ => (false, false),
                                    };
                                    (n.value.clone().unwrap_or_default(), pass, sel)
                                })
                                .unwrap_or((String::new(), false, false));

                            if !is_select {
                                self.selection_focus.focused_input = Some(node_id);
                                self.selection_focus.focused_input_text = initial_val;
                                self.selection_focus.focused_input_is_password = is_pass;
                                self.selection_focus.focused_input_just_focused = true;
                                self.status_line = format!(
                                    "Campo #{} enfocado — escribe directamente con tu teclado y pulsa Enter",
                                    node_id.0
                                );
                            }
                        }
                        CanvasInteraction::HumanType { node_id, text } => {
                            self.send(AppCommand::HumanType { node_id, text });
                        }
                        CanvasInteraction::HumanSubmitFromInput(node_id) => {
                            self.selection_focus.clear_focus();
                            self.send(AppCommand::HumanSubmitFromInput(node_id));
                        }
                        CanvasInteraction::BlurInput => {
                            self.selection_focus.clear_focus();
                        }
                        CanvasInteraction::Scroll { delta_x, delta_y } => {
                            self.send(AppCommand::Execute(AgentAction::Scroll {
                                delta_x,
                                delta_y,
                            }));
                        }
                    }
                }
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label("Loading semantic viewport…");
                });
            }
        });

        self.tick_gui_script(ctx);
    }
}

fn parse_gui_args() -> (String, Option<String>) {
    let mut target: Option<String> = None;
    let mut script_path: Option<String> = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--gui-script" {
            script_path = args.next();
        } else if let Some(rest) = arg.strip_prefix("--gui-script=") {
            script_path = Some(rest.to_string());
        } else if !arg.starts_with('-') && target.is_none() {
            target = Some(arg);
        }
    }

    let resolved_target = target.unwrap_or_else(|| {
        if Path::new("tests/fixtures/styled_showcase.html").exists() {
            "tests/fixtures/styled_showcase.html".to_string()
        } else if Path::new("tests/fixtures/layout_attacks.html").exists() {
            "tests/fixtures/layout_attacks.html".to_string()
        } else {
            "https://example.com".to_string()
        }
    });

    (resolved_target, script_path)
}

fn main() -> eframe::Result<()> {
    let (initial_target, script_path) = parse_gui_args();
    let script_runner = script_path.and_then(|path| match GuiScriptRunner::from_file(&path) {
        Ok(runner) => Some(runner),
        Err(err) => {
            eprintln!("Warning: {err}");
            None
        }
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AI Explorer — Semantic AI Browser")
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "AI Explorer",
        options,
        Box::new(move |cc| Ok(Box::new(AiExplorerApp::new(cc, initial_target, script_runner)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_selection_focus() -> SelectionFocusState {
        SelectionFocusState {
            selected_node: Some(SemanticNodeId(33)),
            focused_input: Some(SemanticNodeId(33)),
            focused_input_text: "rust programming".to_string(),
            focused_input_is_password: true,
            focused_input_just_focused: true,
            input_draft: "draft".to_string(),
        }
    }

    #[test]
    fn url_change_clears_selection_focus_and_draft() {
        let mut state = active_selection_focus();

        let changed = state.on_snapshot_url(
            Some("https://www.google.com/"),
            "https://news.ycombinator.com/",
        );

        assert!(changed);
        assert_eq!(state, SelectionFocusState::default());
    }

    #[test]
    fn explicit_clear_resets_selection_focus_on_reload_or_navigation() {
        let mut state = active_selection_focus();

        state.clear();

        assert_eq!(state.selected_node, None);
        assert_eq!(state.focused_input, None);
        assert!(state.focused_input_text.is_empty());
        assert!(!state.focused_input_is_password);
        assert!(!state.focused_input_just_focused);
        assert!(state.input_draft.is_empty());
    }

    #[test]
    fn same_url_and_initial_snapshot_preserve_selection_and_focus() {
        let mut state = active_selection_focus();
        let expected = state.clone();

        assert!(!state.on_snapshot_url(None, "https://www.google.com/"));
        assert_eq!(state, expected);

        assert!(!state.on_snapshot_url(
            Some("https://www.google.com/"),
            "https://www.google.com/",
        ));
        assert_eq!(state, expected);
    }

    #[test]
    fn clear_focus_clears_input_fields_without_dropping_selected_node() {
        let mut state = active_selection_focus();

        state.clear_focus();

        assert_eq!(state.selected_node, Some(SemanticNodeId(33)));
        assert_eq!(state.focused_input, None);
        assert!(state.focused_input_text.is_empty());
        assert!(!state.focused_input_is_password);
        assert!(!state.focused_input_just_focused);
        assert_eq!(state.input_draft, "draft");
    }

    fn relative_luminance(c: Color32) -> f32 {
        fn linear(v: u8) -> f32 {
            let s = f32::from(v) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
    }

    #[test]
    fn dark_mode_sender_and_warning_colors_have_high_contrast() {
        let dark = egui::Visuals::dark();
        let bg_lum = relative_luminance(dark.panel_fill);

        for sender in ["Copilot", "You", "LLM Error", "Runtime"] {
            let color = copilot_sender_color(sender, &dark);
            let lum = relative_luminance(color);
            let contrast_ratio = (lum.max(bg_lum) + 0.05) / (lum.min(bg_lum) + 0.05);
            assert!(
                contrast_ratio >= 4.5,
                "sender '{sender}' color {color:?} has low dark-mode contrast ratio {contrast_ratio:.2}"
            );
        }

        let ship_warn = shipping_warning_color(true);
        let warn_lum = relative_luminance(ship_warn);
        let warn_contrast = (warn_lum.max(bg_lum) + 0.05) / (warn_lum.min(bg_lum) + 0.05);
        assert!(
            warn_contrast >= 4.5,
            "dark-mode shipping warning contrast ratio {warn_contrast:.2} < 4.5"
        );
    }

    #[test]
    fn gui_labels_and_formatters_contain_zero_unsupported_glyphs() {
        const UNSUPPORTED_GUI_GLYPHS: &[char] = &[
            '←', '⟳', '▾', '→', '🏆', '⚡', '🛡', '🔒', '⊞', '★', '▶',
        ];
        fn contains_unsupported_gui_glyph(s: &str) -> bool {
            s.chars().any(|c| UNSUPPORTED_GUI_GLYPHS.contains(&c))
        }

        let labels = [
            LABEL_BACK_BUTTON.to_string(),
            LABEL_RELOAD_BUTTON.to_string(),
            LABEL_DEMOS_MENU.to_string(),
            LABEL_DEMO_SCENARIO_1.to_string(),
            LABEL_DEMO_SCENARIO_2.to_string(),
            LABEL_DEMO_SCENARIO_3.to_string(),
            LABEL_DEMO_SCENARIO_4.to_string(),
            LABEL_OPEN_COMPARE_FULL.to_string(),
            LABEL_BACK_TO_BROWSER.to_string(),
            LABEL_RUN_COMPARE.to_string(),
            BADGE_TOP.to_string(),
            TAG_SENSITIVE_LOCK.to_string(),
            format_compare_best_offer("TechDirecto.es — 149.00 EUR"),
            format_compare_sidebar_best("TechDirecto.es — 149.00 EUR"),
            format_compare_top_title("TechDirecto.es"),
            format_compare_speed_metric(12),
            format_compare_security_metric(3, 1),
            format_vault_entry_label(true, "DNI / NIE"),
        ];

        for text in labels {
            assert!(
                !contains_unsupported_gui_glyph(&text),
                "unexpected unsupported glyph in GUI text: {text}"
            );
        }
    }
}
