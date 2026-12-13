mod canvas;
mod copilot;
mod worker;

use ai_runtime::{AgentAction, AuditDecision, RuntimeConfig};
use canvas::{CanvasInteraction, render_canvas};
use copilot::LlmSettings;
use eframe::egui::{self, Color32, ColorImage, RichText, ScrollArea, TextureHandle, TextureOptions, vec2};
use engine_layout::Viewport;
use engine_render::RenderOptions;
use semantic_dom::{ActionCapabilities, SemanticNodeId, SemanticRole};
use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::sync::mpsc::Receiver;
use tokio::sync::mpsc::UnboundedSender;
use worker::{AppCommand, AppEvent, UiSnapshot, spawn_worker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Copilot,
    Policy,
    Nodes,
    Audit,
}

struct ChatMessage {
    sender: String,
    text: String,
}

struct AiExplorerApp {
    cmd_tx: UnboundedSender<AppCommand>,
    evt_rx: Receiver<AppEvent>,
    snapshot: Option<UiSnapshot>,
    address_bar: String,
    status_line: String,
    last_error: Option<String>,
    show_sidebar: bool,
    active_tab: SidebarTab,
    selected_node: Option<SemanticNodeId>,
    input_draft: String,
    node_filter: String,
    copilot_input: String,
    chat_history: Vec<ChatMessage>,
    llm_settings: LlmSettings,
    svg_export_path: String,
    last_canvas_size: (f32, f32),
    textures: HashMap<String, TextureHandle>,
    failed_images: HashMap<String, String>,
}

impl AiExplorerApp {
    fn new(cc: &eframe::CreationContext<'_>, initial_target: String) -> Self {
        let initial_config = RuntimeConfig::strict_default();
        let initial_render = RenderOptions {
            show_security_overlay: false,
            show_som_badges: true,
            show_legend: true,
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
            active_tab: SidebarTab::Copilot,
            selected_node: None,
            input_draft: String::new(),
            node_filter: String::new(),
            copilot_input: String::new(),
            chat_history: vec![ChatMessage {
                sender: "Copilot".to_string(),
                text: "AI Explorer ready! Try 'summarize', 'audit', 'find <text>', 'scroll down', or click directly on Set-of-Marks #id badges.".to_string(),
            }],
            llm_settings: LlmSettings::default(),
            svg_export_path: "target/browser_snapshot.svg".to_string(),
            last_canvas_size: (960.0, 700.0),
            textures: HashMap::new(),
            failed_images: HashMap::new(),
        }
    }

    fn send(&self, cmd: AppCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(evt) = self.evt_rx.try_recv() {
            match evt {
                AppEvent::Snapshot(snap) => {
                    self.address_bar = snap.url.clone();
                    self.snapshot = Some(*snap);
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
                if ui.button("←").on_hover_text("Back").clicked() {
                    self.send(AppCommand::Back);
                }
                if ui.button("⟳").on_hover_text("Reload").clicked() {
                    self.send(AppCommand::Reload);
                }

                ui.menu_button("Demos ▾", |ui| {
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
                            self.address_bar = target.to_string();
                            self.send(AppCommand::Navigate(target.to_string()));
                            ui.close_menu();
                        }
                    }
                });

                let addr_width = (ui.available_width() - 250.0).max(160.0);
                let resp = ui.add_sized(
                    vec2(addr_width, 24.0),
                    egui::TextEdit::singleline(&mut self.address_bar)
                        .hint_text("Enter https:// URL or local fixture path…"),
                );
                let enter_pressed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if enter_pressed || ui.button("Go").clicked() {
                    let target = self.address_bar.trim().to_string();
                    if !target.is_empty() {
                        self.send(AppCommand::Navigate(target));
                    }
                }

                if let Some(snap) = &self.snapshot {
                    let mut render_opts = snap.render_options;
                    let xray_label = if render_opts.show_security_overlay {
                        RichText::new("X-Ray ON").color(Color32::from_rgb(220, 38, 38))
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
                if let Some(snap) = &self.snapshot {
                    ui.label(RichText::new(&snap.origin).strong());
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Safe: {}", snap.display_list.allowed_count))
                            .color(Color32::from_rgb(22, 163, 74)),
                    );
                    ui.label(
                        RichText::new(format!("Blocked: {}", snap.display_list.blocked_count))
                            .color(Color32::from_rgb(220, 38, 38)),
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
                    RichText::new(&self.status_line).color(Color32::from_rgb(220, 38, 38))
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
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Copilot, "Copilot");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Policy, "Policy");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Nodes, "Nodes");
                    ui.selectable_value(&mut self.active_tab, SidebarTab::Audit, "Audit");
                });
                ui.separator();

                match self.active_tab {
                    SidebarTab::Copilot => self.render_copilot_tab(ui),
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
                    let color = match msg.sender.as_str() {
                        "You" => Color32::from_rgb(37, 99, 235),
                        "LLM Error" => Color32::from_rgb(220, 38, 38),
                        "Runtime" => Color32::from_rgb(22, 163, 74),
                        _ => Color32::from_rgb(15, 23, 42),
                    };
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

        if let Some(sel_id) = self.selected_node {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(format!("Input #{}:", sel_id.0));
                ui.text_edit_singleline(&mut self.input_draft);
                if ui.button("Type").clicked() {
                    let text = std::mem::take(&mut self.input_draft);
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
                    let is_selected = self.selected_node == Some(node.id);
                    if ui
                        .selectable_label(is_selected, format!("#{} {role_str}", node.id.0))
                        .clicked()
                    {
                        self.selected_node = Some(node.id);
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
                for entry in snap.audit_log.iter().rev() {
                    let (badge, color) = match &entry.decision {
                        AuditDecision::Allowed => ("ALLOWED", Color32::from_rgb(22, 163, 74)),
                        AuditDecision::Denied(reason) => {
                            let _ = reason;
                            ("DENIED", Color32::from_rgb(220, 38, 38))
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
                                .color(Color32::from_rgb(220, 38, 38)),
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
}

impl eframe::App for AiExplorerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);
        self.render_top_chrome(ctx);
        self.render_status_bar(ctx);
        self.render_sidebar(ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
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
                let interactions = render_canvas(
                    ui,
                    &snap.display_list,
                    self.selected_node,
                    &self.textures,
                    &self.failed_images,
                );
                for interaction in interactions {
                    match interaction {
                        CanvasInteraction::ClickNode(node_id) => {
                            self.selected_node = Some(node_id);
                            self.send(AppCommand::Execute(AgentAction::Click { node_id }));
                        }
                        CanvasInteraction::SelectInput(node_id) => {
                            self.selected_node = Some(node_id);
                            self.show_sidebar = true;
                            self.active_tab = SidebarTab::Nodes;
                            self.status_line = format!(
                                "Selected input #{} — type in the Nodes tab or Copilot ('type {} <text>')",
                                node_id.0, node_id.0
                            );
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
    }
}

fn default_initial_target() -> String {
    if let Some(arg) = env::args().nth(1) {
        return arg;
    }
    if Path::new("tests/fixtures/styled_showcase.html").exists() {
        "tests/fixtures/styled_showcase.html".to_string()
    } else if Path::new("tests/fixtures/layout_attacks.html").exists() {
        "tests/fixtures/layout_attacks.html".to_string()
    } else {
        "https://example.com".to_string()
    }
}

fn main() -> eframe::Result<()> {
    let initial_target = default_initial_target();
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
        Box::new(move |cc| Ok(Box::new(AiExplorerApp::new(cc, initial_target)))),
    )
}
