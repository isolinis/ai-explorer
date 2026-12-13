pub mod ascii;
pub mod svg;

pub use ascii::render_ascii;
pub use svg::render_svg;

use engine_layout::{LayoutRect, LayoutTree, Viewport};
use semantic_dom::{
    ActionCapabilities, AgentSecurityPolicy, SemanticGraph, SemanticNode, SemanticNodeId,
    SemanticRole, VisibilityFlags,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderOptions {
    pub show_security_overlay: bool,
    pub show_som_badges: bool,
    pub show_legend: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            show_security_overlay: false,
            show_som_badges: true,
            show_legend: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderNodeStatus {
    Allowed,
    BlockedHidden,
    BlockedUntrusted,
    BlockedSensitive,
    OutsideViewport,
}

impl RenderNodeStatus {
    pub fn short_tag(&self) -> &'static str {
        match self {
            Self::Allowed => "OK",
            Self::BlockedHidden => "BLOCKED[HIDDEN]",
            Self::BlockedUntrusted => "BLOCKED[UNTRUSTED]",
            Self::BlockedSensitive => "BLOCKED[SENSITIVE]",
            Self::OutsideViewport => "OFF_VIEWPORT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub fn to_css(&self) -> String {
        if (self.a - 1.0).abs() < f32::EPSILON {
            format!("rgb({},{},{})", self.r, self.g, self.b)
        } else {
            format!("rgba({},{},{},{:.2})", self.r, self.g, self.b, self.a)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StrokeStyle {
    pub color: Color,
    pub width: f32,
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DisplayCommand {
    FillRect {
        node_id: SemanticNodeId,
        rect: LayoutRect,
        color: Color,
    },
    StrokeRect {
        node_id: SemanticNodeId,
        rect: LayoutRect,
        stroke: StrokeStyle,
    },
    DrawText {
        node_id: SemanticNodeId,
        x: f32,
        y: f32,
        text: String,
        font_size: f32,
        color: Color,
    },
    DrawBadge {
        node_id: SemanticNodeId,
        x: f32,
        y: f32,
        label: String,
        background: Color,
        foreground: Color,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderedNodeMeta {
    pub node_id: SemanticNodeId,
    pub role_name: String,
    pub status: RenderNodeStatus,
    pub viewport_rect: LayoutRect,
    pub interactive: bool,
    pub display_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayList {
    pub viewport: Viewport,
    pub commands: Vec<DisplayCommand>,
    pub nodes: Vec<RenderedNodeMeta>,
    pub allowed_count: usize,
    pub blocked_count: usize,
}

/// Construye un `DisplayList` agnóstico de backend en orden de pintado (z-order) y coordenadas
/// de viewport, aplicando la política de seguridad y redactando campos sensibles.
pub fn build_display_list(
    graph: &SemanticGraph,
    layout: &LayoutTree,
    policy: &AgentSecurityPolicy,
    options: &RenderOptions,
) -> DisplayList {
    let viewport = layout.viewport;
    let canvas_rect = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: viewport.width,
        height: viewport.height,
    };

    let mut commands = Vec::new();
    let mut nodes = Vec::new();
    let mut allowed_count = 0;
    let mut blocked_count = 0;

    for &node_id in &layout.paint_order {
        let Some(node) = graph.get(node_id) else {
            continue;
        };
        if matches!(node.role, SemanticRole::Document) {
            continue;
        }
        let Some(computed) = layout.get(node_id) else {
            continue;
        };

        let status = classify_node_status(graph, node_id, policy);
        if status == RenderNodeStatus::Allowed {
            allowed_count += 1;
        } else {
            blocked_count += 1;
            if !options.show_security_overlay {
                continue;
            }
        }

        let mut vp_rect = LayoutRect {
            x: computed.rect.x - viewport.scroll_x,
            y: computed.rect.y - viewport.scroll_y,
            width: computed.rect.width,
            height: computed.rect.height,
        };

        // Para cajas bloqueadas de tamaño 0 dentro del viewport, dar un marcador visible mínimo.
        if status != RenderNodeStatus::Allowed
            && (vp_rect.width <= 0.0 || vp_rect.height <= 0.0)
            && vp_rect.x >= 0.0
            && vp_rect.x < viewport.width
            && vp_rect.y >= 0.0
            && vp_rect.y < viewport.height
        {
            vp_rect.width = vp_rect.width.max(24.0);
            vp_rect.height = vp_rect.height.max(18.0);
        }

        let Some(visible_rect) = vp_rect.intersect(&canvas_rect) else {
            continue;
        };

        let effective_actions = node.allowed_actions & policy.permitted_actions;
        let interactive = status == RenderNodeStatus::Allowed
            && effective_actions.intersects(
                ActionCapabilities::CLICK
                    | ActionCapabilities::TYPE_TEXT
                    | ActionCapabilities::SUBMIT,
            );

        if status != RenderNodeStatus::Allowed {
            let (fill, stroke_color) = blocked_palette(status);
            commands.push(DisplayCommand::FillRect {
                node_id,
                rect: visible_rect,
                color: fill,
            });
            commands.push(DisplayCommand::StrokeRect {
                node_id,
                rect: visible_rect,
                stroke: StrokeStyle {
                    color: stroke_color,
                    width: 1.5,
                    dashed: true,
                },
            });
            let tag = format!("{} #{}", status.short_tag(), node_id.0);
            commands.push(DisplayCommand::DrawBadge {
                node_id,
                x: visible_rect.x + 2.0,
                y: visible_rect.y + 2.0,
                label: tag,
                background: stroke_color,
                foreground: Color::rgb(255, 255, 255),
            });

            nodes.push(RenderedNodeMeta {
                node_id,
                role_name: role_short_name(&node.role).to_string(),
                status,
                viewport_rect: visible_rect,
                interactive: false,
                display_text: None,
            });
            continue;
        }

        let (fill, stroke) = allowed_palette(&node.role, interactive);
        if let Some(fill_color) = fill {
            commands.push(DisplayCommand::FillRect {
                node_id,
                rect: visible_rect,
                color: fill_color,
            });
        }
        if let Some(stroke_style) = stroke {
            commands.push(DisplayCommand::StrokeRect {
                node_id,
                rect: visible_rect,
                stroke: stroke_style,
            });
        }

        let display_text = safe_display_text(node);
        if let Some(text) = &display_text {
            let font_size = text_font_size(node);
            commands.push(DisplayCommand::DrawText {
                node_id,
                x: visible_rect.x + 6.0,
                y: visible_rect.y + font_size.min(visible_rect.height) + 2.0,
                text: truncate_text(text, 90),
                font_size,
                color: Color::rgb(15, 23, 42),
            });
        }

        if options.show_som_badges && interactive {
            commands.push(DisplayCommand::DrawBadge {
                node_id,
                x: (visible_rect.right() - 28.0).max(visible_rect.x + 2.0),
                y: visible_rect.y + 2.0,
                label: format!("#{}", node_id.0),
                background: Color::rgb(37, 99, 235),
                foreground: Color::rgb(255, 255, 255),
            });
        }

        nodes.push(RenderedNodeMeta {
            node_id,
            role_name: role_short_name(&node.role).to_string(),
            status,
            viewport_rect: visible_rect,
            interactive,
            display_text,
        });
    }

    DisplayList {
        viewport,
        commands,
        nodes,
        allowed_count,
        blocked_count,
    }
}

fn classify_node_status(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
) -> RenderNodeStatus {
    let mut chain = vec![node_id];
    let mut cursor = graph.get(node_id).and_then(|n| n.parent);
    while let Some(parent_id) = cursor {
        chain.push(parent_id);
        cursor = graph.get(parent_id).and_then(|n| n.parent);
    }
    chain.reverse();

    for id in chain {
        let Some(node) = graph.get(id) else {
            return RenderNodeStatus::BlockedHidden;
        };
        if node.provenance.trust_level < policy.min_trust_level {
            return RenderNodeStatus::BlockedUntrusted;
        }
        if !node.visibility.is_human_readable() {
            return RenderNodeStatus::BlockedHidden;
        }
        if node.role.is_sensitive() && !policy.allow_sensitive_fields {
            return RenderNodeStatus::BlockedSensitive;
        }
        if policy.require_in_viewport && !node.visibility.contains(VisibilityFlags::IN_VIEWPORT) {
            return RenderNodeStatus::OutsideViewport;
        }
    }

    RenderNodeStatus::Allowed
}

fn safe_display_text(node: &SemanticNode) -> Option<String> {
    match &node.role {
        SemanticRole::TextInput { is_sensitive, .. } => {
            let label = node.label.as_deref().unwrap_or("Input");
            if *is_sensitive {
                Some(format!("{label}: [REDACTED]"))
            } else if let Some(val) = &node.value {
                Some(format!("{label}: {val}"))
            } else {
                Some(label.to_string())
            }
        }
        SemanticRole::Image { alt } => Some(format!(
            "[IMG: {}]",
            alt.as_deref().unwrap_or("image")
        )),
        _ => node.label.clone(),
    }
}

fn text_font_size(node: &SemanticNode) -> f32 {
    if let Some(px) = node.layout_hints.font_size_px {
        return f32::from(px).clamp(10.0, 28.0);
    }
    match node.role {
        SemanticRole::Heading { level: 1 } => 22.0,
        SemanticRole::Heading { level: 2 } => 18.0,
        SemanticRole::Heading { level: 3 } => 16.0,
        _ => 13.0,
    }
}

fn role_short_name(role: &SemanticRole) -> &'static str {
    match role {
        SemanticRole::Document => "Document",
        SemanticRole::MainContent => "MainContent",
        SemanticRole::Navigation => "Navigation",
        SemanticRole::Container => "Container",
        SemanticRole::Heading { .. } => "Heading",
        SemanticRole::Text => "Text",
        SemanticRole::Link { .. } => "Link",
        SemanticRole::Button => "Button",
        SemanticRole::TextInput { .. } => "TextInput",
        SemanticRole::Form => "Form",
        SemanticRole::Table => "Table",
        SemanticRole::Image { .. } => "Image",
    }
}

fn allowed_palette(role: &SemanticRole, interactive: bool) -> (Option<Color>, Option<StrokeStyle>) {
    match role {
        SemanticRole::MainContent | SemanticRole::Navigation | SemanticRole::Form => (
            Some(Color::rgba(241, 245, 249, 0.55)),
            Some(StrokeStyle {
                color: Color::rgb(148, 163, 184),
                width: 1.0,
                dashed: false,
            }),
        ),
        SemanticRole::Button => (
            Some(Color::rgba(219, 234, 254, 0.9)),
            Some(StrokeStyle {
                color: Color::rgb(37, 99, 235),
                width: 1.5,
                dashed: false,
            }),
        ),
        SemanticRole::Link { .. } => (
            Some(Color::rgba(224, 242, 254, 0.65)),
            Some(StrokeStyle {
                color: Color::rgb(2, 132, 199),
                width: 1.0,
                dashed: false,
            }),
        ),
        SemanticRole::TextInput { .. } => (
            Some(Color::rgb(255, 255, 255)),
            Some(StrokeStyle {
                color: if interactive {
                    Color::rgb(22, 163, 74)
                } else {
                    Color::rgb(100, 116, 139)
                },
                width: 1.5,
                dashed: false,
            }),
        ),
        SemanticRole::Image { .. } | SemanticRole::Table => (
            Some(Color::rgba(226, 232, 240, 0.7)),
            Some(StrokeStyle {
                color: Color::rgb(100, 116, 139),
                width: 1.0,
                dashed: false,
            }),
        ),
        SemanticRole::Container => (
            Some(Color::rgba(255, 255, 255, 0.8)),
            Some(StrokeStyle {
                color: Color::rgb(203, 213, 225),
                width: 1.0,
                dashed: false,
            }),
        ),
        SemanticRole::Heading { .. } | SemanticRole::Text | SemanticRole::Document => (None, None),
    }
}

fn blocked_palette(status: RenderNodeStatus) -> (Color, Color) {
    match status {
        RenderNodeStatus::BlockedHidden => {
            (Color::rgba(254, 226, 226, 0.35), Color::rgb(220, 38, 38))
        }
        RenderNodeStatus::BlockedUntrusted => {
            (Color::rgba(243, 232, 255, 0.35), Color::rgb(147, 51, 234))
        }
        RenderNodeStatus::BlockedSensitive => {
            (Color::rgba(254, 243, 199, 0.4), Color::rgb(217, 119, 6))
        }
        RenderNodeStatus::OutsideViewport => {
            (Color::rgba(226, 232, 240, 0.25), Color::rgb(100, 116, 139))
        }
        RenderNodeStatus::Allowed => (Color::rgba(220, 252, 231, 0.3), Color::rgb(22, 163, 74)),
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_layout::compute_layout;
    use engine_parser::parse_html_to_semantic;
    use semantic_dom::TrustLevel;

    fn strict_policy() -> AgentSecurityPolicy {
        AgentSecurityPolicy {
            min_trust_level: TrustLevel::WebContent,
            permitted_actions: ActionCapabilities::READ | ActionCapabilities::CLICK,
            allow_sensitive_fields: false,
            require_in_viewport: false,
        }
    }

    #[test]
    fn svg_renderer_escapes_xml_adds_som_badges_and_never_leaks_blocked_or_secret_text() {
        let html = r#"
            <html>
              <body>
                <main>
                  <div style="position: absolute; top: 0px; left: 0px; width: 400px; height: 60px; z-index: 1;">
                    <p>OCCLUDED_INJECTION_SECRET</p>
                  </div>
                  <div style="position: absolute; top: 0px; left: 0px; width: 400px; height: 60px; background: white; z-index: 10;">
                    Banner
                  </div>
                  <div style="height: 80px;"></div>
                  <h1>A &amp; B &lt;Demo&gt;</h1>
                  <form>
                    <input type="password" aria-label="Secret Key" value="super-secret-val" />
                    <button>Continue</button>
                  </form>
                </main>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let layout = compute_layout(&mut graph, Viewport::new(800.0, 600.0)).expect("layout");

        // Sin security overlay: solo nodos permitidos, sin texto oculto ni secretos.
        let default_opts = RenderOptions::default();
        let dl_clean = build_display_list(&graph, &layout, &strict_policy(), &default_opts);
        let svg_clean = render_svg(&dl_clean, &default_opts);

        assert!(svg_clean.starts_with("<svg "));
        assert!(svg_clean.trim_end().ends_with("</svg>"));
        assert!(svg_clean.contains("A &amp; B &lt;Demo&gt;"));
        assert!(svg_clean.contains("data-som-badge="));
        assert!(!svg_clean.contains("OCCLUDED_INJECTION_SECRET"));
        assert!(!svg_clean.contains("super-secret-val"));
        assert!(!svg_clean.contains("BLOCKED["));

        // Con security overlay: muestra etiquetas diagnósticas, pero jamás el payload o secreto.
        let overlay_opts = RenderOptions {
            show_security_overlay: true,
            ..RenderOptions::default()
        };
        let dl_overlay = build_display_list(&graph, &layout, &strict_policy(), &overlay_opts);
        let svg_overlay = render_svg(&dl_overlay, &overlay_opts);

        assert!(dl_overlay.blocked_count > 0);
        assert!(svg_overlay.contains("BLOCKED[HIDDEN]"));
        assert!(svg_overlay.contains("BLOCKED[SENSITIVE]"));
        assert!(!svg_overlay.contains("OCCLUDED_INJECTION_SECRET"));
        assert!(!svg_overlay.contains("super-secret-val"));

        // Incluso permitiendo campos sensibles estructuralmente, su valor siempre sale redactado.
        let permissive = AgentSecurityPolicy {
            allow_sensitive_fields: true,
            ..strict_policy()
        };
        let dl_perm = build_display_list(&graph, &layout, &permissive, &default_opts);
        let svg_perm = render_svg(&dl_perm, &default_opts);
        assert!(svg_perm.contains("[REDACTED]"));
        assert!(!svg_perm.contains("super-secret-val"));
    }

    #[test]
    fn ascii_renderer_outputs_exact_grid_and_respects_scroll() {
        let html = r#"
            <html>
              <body>
                <main>
                  <h1>Header</h1>
                  <div style="height: 900px;"></div>
                  <button>Footer CTA</button>
                </main>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let mut vp = Viewport::new(800.0, 600.0);
        vp.scroll_y = 700.0;
        let layout = compute_layout(&mut graph, vp).expect("layout");

        let dl = build_display_list(&graph, &layout, &strict_policy(), &RenderOptions::default());
        let ascii = render_ascii(&dl, 60, 16);
        let lines: Vec<&str> = ascii.lines().collect();

        // 1 línea de cabecera + 16 filas de grid
        assert_eq!(lines.len(), 17);
        assert!(lines[0].contains("scroll 0, 700"));
        assert!(ascii.contains("Footer CTA"));
        assert!(!ascii.contains("Header"));
    }
}
