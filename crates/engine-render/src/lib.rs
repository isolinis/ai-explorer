pub mod ascii;
pub mod reader;
pub mod svg;

pub use ascii::render_ascii;
pub use reader::{ReaderStats, build_reader_display_list, build_reader_display_list_with_stats};
pub use svg::render_svg;

use engine_layout::{LayoutRect, LayoutTree, Viewport};
use semantic_dom::{
    ActionCapabilities, AgentSecurityPolicy, CssColor, SemanticGraph, SemanticNode,
    SemanticNodeId, SemanticRole, TextAlign, VisibilityFlags,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderOptions {
    pub show_security_overlay: bool,
    pub show_som_badges: bool,
    pub show_legend: bool,
    pub reader_mode: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            show_security_overlay: false,
            show_som_badges: true,
            show_legend: true,
            reader_mode: false,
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

    pub fn from_css(c: CssColor) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
            a: f32::from(c.a) / 255.0,
        }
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
        radius: f32,
    },
    StrokeRect {
        node_id: SemanticNodeId,
        rect: LayoutRect,
        stroke: StrokeStyle,
        radius: f32,
    },
    DrawText {
        node_id: SemanticNodeId,
        x: f32,
        y: f32,
        text: String,
        font_size: f32,
        bold: bool,
        color: Color,
    },
    DrawImage {
        node_id: SemanticNodeId,
        rect: LayoutRect,
        src: String,
        alt: Option<String>,
        radius: f32,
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
    pub page_background: Color,
    pub commands: Vec<DisplayCommand>,
    pub nodes: Vec<RenderedNodeMeta>,
    pub allowed_count: usize,
    pub blocked_count: usize,
}

/// Construye un `DisplayList` agnóstico de backend en orden de pintado (z-order) y coordenadas
/// de viewport, aplicando estilos CSS reales, política de seguridad y redacción de secretos.
pub fn build_display_list(
    graph: &SemanticGraph,
    layout: &LayoutTree,
    policy: &AgentSecurityPolicy,
    options: &RenderOptions,
) -> DisplayList {
    if options.reader_mode {
        return build_reader_display_list(graph, layout, policy, options);
    }
    let viewport = layout.viewport;
    let canvas_rect = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: viewport.width,
        height: viewport.height,
    };

    let root_bg_css = graph
        .get(graph.root)
        .and_then(|root| root.visual_style.background_color)
        .filter(|c| c.is_opaque());
    let page_background = root_bg_css
        .map(Color::from_css)
        .unwrap_or(Color::rgb(255, 255, 255));
    let page_is_dark = root_bg_css.is_some_and(|c| c.relative_luminance() < 0.2);

    let mut commands = Vec::new();
    let mut nodes = Vec::new();
    let mut allowed_count = 0;
    let mut blocked_count = 0;

    for &node_id in &layout.paint_order {
        let Some(node) = graph.get(node_id) else {
            continue;
        };
        if matches!(node.role, SemanticRole::Document) || node.visual_style.is_line_break {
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
                radius: 2.0,
            });
            commands.push(DisplayCommand::StrokeRect {
                node_id,
                rect: visible_rect,
                stroke: StrokeStyle {
                    color: stroke_color,
                    width: 1.5,
                    dashed: true,
                },
                radius: 2.0,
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

        let radius = f32::from(node.visual_style.border_radius_px);
        let (fill, stroke, eff_radius) = styled_palette(node, interactive, radius);
        if let Some(fill_color) = fill {
            commands.push(DisplayCommand::FillRect {
                node_id,
                rect: visible_rect,
                color: fill_color,
                radius: eff_radius,
            });
        }
        if let Some(stroke_style) = stroke {
            commands.push(DisplayCommand::StrokeRect {
                node_id,
                rect: visible_rect,
                stroke: stroke_style,
                radius: eff_radius,
            });
        }

        if let SemanticRole::Image {
            alt,
            src: Some(src),
        } = &node.role
        {
            commands.push(DisplayCommand::DrawImage {
                node_id,
                rect: visible_rect,
                src: src.clone(),
                alt: alt.clone(),
                radius: eff_radius,
            });
        } else {
            let display_text = safe_display_text(node);
            if let Some(raw_text) = &display_text {
                let is_icon_link = matches!(node.role, SemanticRole::Link { .. })
                    && node.children.is_empty()
                    && visible_rect.width <= 48.0
                    && visible_rect.height <= 48.0
                    && raw_text.chars().count() > 6;

                let is_input_placeholder = matches!(
                    node.role,
                    SemanticRole::TextInput {
                        is_sensitive: false,
                        ..
                    }
                ) && node.value.as_deref().unwrap_or("").is_empty();

                let font_size = if is_icon_link {
                    18.0
                } else {
                    text_font_size(graph, node)
                };
                let bold = !is_icon_link && is_bold_node(graph, node);
                let text_color = if is_input_placeholder {
                    Color::rgb(148, 163, 184)
                } else {
                    text_color_for_node(graph, node, page_is_dark)
                };
                let is_button_node = matches!(node.role, SemanticRole::Button);
                let is_button_child = node
                    .parent
                    .and_then(|pid| graph.get(pid))
                    .is_some_and(|p| {
                        matches!(p.role, SemanticRole::Button)
                            || (matches!(p.role, SemanticRole::Link { .. })
                                && p.visual_style.background_color.is_some())
                    });
                let is_button_text = is_button_node || is_button_child;
                let is_boxed_control = is_button_node
                    || matches!(node.role, SemanticRole::TextInput { .. })
                    || fill.is_some()
                    || stroke.is_some();

                let align = if is_button_text || is_icon_link {
                    TextAlign::Center
                } else if matches!(node.role, SemanticRole::TextInput { .. }) {
                    TextAlign::Left
                } else {
                    effective_text_align(graph, node)
                };
                let inset_x = if is_icon_link || is_button_child {
                    0.0
                } else if is_boxed_control {
                    8.0
                } else {
                    0.0
                };

                let lines = if is_icon_link {
                    vec!["[+]".to_string()]
                } else {
                    wrap_text_lines(raw_text, font_size, visible_rect.width, inset_x * 2.0)
                };
                let line_h = (font_size * 1.35).max(12.0);
                let single_line = lines.len() == 1;
                for (line_idx, line) in lines.into_iter().enumerate() {
                    let y = if ((is_button_text && single_line)
                        || is_icon_link
                        || matches!(node.role, SemanticRole::TextInput { .. }))
                        && line_idx == 0
                    {
                        visible_rect.y + (visible_rect.height + font_size) * 0.5 - 2.0
                    } else {
                        visible_rect.y
                            + (line_idx as f32) * line_h
                            + font_size.min(visible_rect.height)
                            + 1.0
                    };
                    if line_idx > 0 && y > visible_rect.bottom() + 4.0 {
                        break;
                    }
                    let text_x = aligned_text_x(visible_rect, &line, font_size, align, inset_x);
                    commands.push(DisplayCommand::DrawText {
                        node_id,
                        x: text_x,
                        y,
                        text: line,
                        font_size,
                        bold,
                        color: text_color,
                    });
                }
            }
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
            display_text: safe_display_text(node),
        });
    }

    DisplayList {
        viewport,
        page_background,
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
        SemanticRole::Text => node.label.clone(),
        SemanticRole::TextInput { is_sensitive, .. } => {
            if *is_sensitive {
                let label = node.label.as_deref().unwrap_or("Password");
                Some(format!("{label}: [REDACTED]"))
            } else if let Some(val) = node.value.as_deref().filter(|v| !v.is_empty()) {
                Some(val.to_string())
            } else {
                node.label.clone()
            }
        }
        SemanticRole::Image { alt, .. } => {
            Some(format!("[IMG: {}]", alt.as_deref().unwrap_or("image")))
        }
        SemanticRole::Button | SemanticRole::Link { .. } if node.children.is_empty() => {
            node.label.clone()
        }
        _ => None,
    }
}

fn text_font_size(graph: &SemanticGraph, node: &SemanticNode) -> f32 {
    if let Some(px) = node.layout_hints.font_size_px {
        return f32::from(px).clamp(10.0, 36.0);
    }
    if let Some(size) = heading_font_size(&node.role) {
        return size;
    }
    if let Some(parent) = node.parent.and_then(|pid| graph.get(pid)) {
        if let Some(px) = parent.layout_hints.font_size_px {
            return f32::from(px).clamp(10.0, 36.0);
        }
        if let Some(size) = heading_font_size(&parent.role) {
            return size;
        }
    }
    14.0
}

fn heading_font_size(role: &SemanticRole) -> Option<f32> {
    match role {
        SemanticRole::Heading { level: 1 } => Some(24.0),
        SemanticRole::Heading { level: 2 } => Some(20.0),
        SemanticRole::Heading { level: 3 } => Some(17.0),
        SemanticRole::Heading { level: 4 } => Some(15.0),
        _ => None,
    }
}

fn is_bold_node(graph: &SemanticGraph, node: &SemanticNode) -> bool {
    if node.visual_style.font_bold {
        return true;
    }
    matches!(node.role, SemanticRole::Heading { .. })
        || node.parent.and_then(|pid| graph.get(pid)).is_some_and(|p| {
            p.visual_style.font_bold || matches!(p.role, SemanticRole::Heading { .. })
        })
}

fn effective_text_align(graph: &SemanticGraph, node: &SemanticNode) -> TextAlign {
    if node.visual_style.text_align != TextAlign::Left {
        return node.visual_style.text_align;
    }
    node.parent
        .and_then(|pid| graph.get(pid))
        .map(|p| p.visual_style.text_align)
        .unwrap_or(TextAlign::Left)
}

fn proportional_text_width(text: &str, font_size: f32) -> f32 {
    let units: f32 = text
        .chars()
        .map(|ch| {
            if matches!(
                ch,
                'i' | 'l'
                    | 'I'
                    | 'j'
                    | 't'
                    | 'f'
                    | 'r'
                    | '.'
                    | ','
                    | ':'
                    | ';'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '/'
                    | '-'
                    | '!'
                    | '|'
                    | ' '
            ) {
                0.35
            } else if ch == 'm' || ch == 'w' || ch == 'M' || ch == 'W' || ch.is_ascii_uppercase() {
                0.66
            } else if ch.is_ascii_digit() || matches!(ch, '–' | '—') {
                0.58
            } else {
                0.52
            }
        })
        .sum();
    units * font_size
}

fn aligned_text_x(
    rect: LayoutRect,
    text: &str,
    font_size: f32,
    align: TextAlign,
    inset_x: f32,
) -> f32 {
    let est_w = proportional_text_width(text, font_size);
    match align {
        TextAlign::Left => rect.x + inset_x,
        TextAlign::Center => (rect.x + (rect.width - est_w) * 0.5).max(rect.x + inset_x.min(4.0)),
        TextAlign::Right => (rect.right() - est_w - inset_x).max(rect.x + inset_x.min(4.0)),
    }
}

fn text_color_for_node(graph: &SemanticGraph, node: &SemanticNode, page_is_dark: bool) -> Color {
    if let Some(c) = node.visual_style.text_color {
        return Color::from_css(c);
    }
    if let Some(c) = node
        .parent
        .and_then(|pid| graph.get(pid))
        .and_then(|p| p.visual_style.text_color)
    {
        return Color::from_css(c);
    }

    let is_link = matches!(node.role, SemanticRole::Link { .. })
        || node
            .parent
            .and_then(|pid| graph.get(pid))
            .is_some_and(|p| matches!(p.role, SemanticRole::Link { .. }));
    if is_link {
        if page_is_dark {
            Color::rgb(96, 165, 250)
        } else {
            Color::rgb(3, 105, 161)
        }
    } else if page_is_dark {
        Color::rgb(241, 245, 249)
    } else {
        Color::rgb(15, 23, 42)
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

fn styled_palette(
    node: &SemanticNode,
    interactive: bool,
    css_radius: f32,
) -> (Option<Color>, Option<StrokeStyle>, f32) {
    let visual = &node.visual_style;
    let css_fill = visual.background_color.map(Color::from_css);
    let css_stroke = if visual.border_width_px > 0 {
        Some(StrokeStyle {
            color: visual
                .border_color
                .map(Color::from_css)
                .unwrap_or(Color::rgb(203, 213, 225)),
            width: f32::from(visual.border_width_px),
            dashed: false,
        })
    } else {
        None
    };

    if css_fill.is_some() || css_stroke.is_some() {
        return (css_fill, css_stroke, css_radius);
    }

    // Defaults limpios tipo navegador para widgets nativos sin CSS explícito
    match &node.role {
        SemanticRole::Button => (
            Some(Color::rgb(241, 245, 249)),
            Some(StrokeStyle {
                color: Color::rgb(148, 163, 184),
                width: 1.0,
                dashed: false,
            }),
            css_radius.max(5.0),
        ),
        SemanticRole::TextInput { .. } => (
            Some(Color::rgb(255, 255, 255)),
            Some(StrokeStyle {
                color: if interactive {
                    Color::rgb(100, 116, 139)
                } else {
                    Color::rgb(203, 213, 225)
                },
                width: 1.0,
                dashed: false,
            }),
            css_radius.max(4.0),
        ),
        SemanticRole::Image { src: Some(_), .. } => (None, None, css_radius),
        SemanticRole::Image { src: None, .. } => (
            Some(Color::rgba(226, 232, 240, 0.7)),
            Some(StrokeStyle {
                color: Color::rgb(148, 163, 184),
                width: 1.0,
                dashed: false,
            }),
            css_radius,
        ),
        _ => (None, None, css_radius),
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

fn wrap_text_lines(
    text: &str,
    font_size: f32,
    max_width: f32,
    horizontal_padding: f32,
) -> Vec<String> {
    let char_w = (font_size * 0.49).max(4.0);
    let usable_width = (max_width - horizontal_padding).max(24.0);
    if proportional_text_width(text, font_size) <= usable_width + 2.0 {
        return vec![text.to_string()];
    }

    let max_chars = (usable_width / char_w).floor().max(8.0) as usize;
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0.0_f32;
    let space_w = 0.33 * font_size;

    for word in text.split_whitespace() {
        let word_w = proportional_text_width(word, font_size);
        if current.is_empty() {
            if word_w <= usable_width + 2.0 {
                current.push_str(word);
                current_w = word_w;
            } else {
                // Partir palabras extremadamente largas (e.g., URLs) en segmentos de max_chars
                let mut chunk = String::new();
                for ch in word.chars() {
                    chunk.push(ch);
                    if chunk.chars().count() >= max_chars {
                        lines.push(std::mem::take(&mut chunk));
                    }
                }
                if !chunk.is_empty() {
                    current_w = proportional_text_width(&chunk, font_size);
                    current = chunk;
                }
            }
        } else if current_w + space_w + word_w <= usable_width + 2.0 {
            current.push(' ');
            current.push_str(word);
            current_w += space_w + word_w;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
            current_w = word_w;
        }
    }

    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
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

        assert_eq!(lines.len(), 17);
        assert!(lines[0].contains("scroll 0, 700"));
        assert!(ascii.contains("Footer CTA"));
        assert!(!ascii.contains("Header"));
    }

    #[test]
    fn renders_real_css_colors_radius_bold_and_images() {
        let html = r#"
            <html>
              <head>
                <style>
                  body { background-color: #f0f0f2; }
                  .card { width: 600px; margin: 20px auto; padding: 20px; background: #ffffff; border-radius: 10px; }
                </style>
              </head>
              <body>
                <div class="card">
                  <h1>Example Domain</h1>
                  <a href="https://iana.org">More information...</a>
                  <img src="/logo.png" alt="Logo" />
                </div>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let layout = compute_layout(&mut graph, Viewport::new(1000.0, 600.0)).expect("layout");
        let dl = build_display_list(&graph, &layout, &strict_policy(), &RenderOptions::default());

        assert_eq!(dl.page_background, Color::rgb(0xf0, 0xf0, 0xf2));
        assert!(dl.commands.iter().any(|c| matches!(
            c,
            DisplayCommand::FillRect { radius, color, .. }
            if (*radius - 10.0).abs() < f32::EPSILON && *color == Color::rgb(255, 255, 255)
        )));
        assert!(dl.commands.iter().any(|c| matches!(
            c,
            DisplayCommand::DrawText { text, font_size, bold, .. }
            if text == "Example Domain" && (*font_size - 24.0).abs() < f32::EPSILON && *bold
        )));
        assert!(dl.commands.iter().any(|c| matches!(
            c,
            DisplayCommand::DrawText { text, color, .. }
            if text == "More information..." && *color == Color::rgb(3, 105, 161)
        )));
        assert!(dl.commands.iter().any(|c| matches!(
            c,
            DisplayCommand::DrawImage { src, .. } if src == "https://example.com/logo.png"
        )));
    }

    #[test]
    fn wraps_long_paragraphs_into_multiple_lines_without_truncating() {
        let long_text = "This is a realistic multi-sentence paragraph designed to verify that engine-render wraps long lines cleanly across multiple DrawText commands instead of truncating everything at 110 characters.";
        let html = format!("<main><div style=\"width: 320px;\"><p>{long_text}</p></div></main>");

        let mut graph = parse_html_to_semantic(&html, "https://example.com").expect("parse");
        let layout = compute_layout(&mut graph, Viewport::new(800.0, 600.0)).expect("layout");
        let dl = build_display_list(&graph, &layout, &strict_policy(), &RenderOptions::default());

        let text_cmds: Vec<&str> = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();

        assert!(
            text_cmds.len() >= 3,
            "expected paragraph wrapped into >= 3 lines, got {:?}",
            text_cmds
        );
        let rejoined = text_cmds.join(" ");
        assert!(rejoined.contains("110 characters."));
        assert!(!rejoined.contains('…'));
    }

    #[test]
    fn renders_google_like_inline_rows_right_topbar_and_unclipped_labels() {
        let html = r##"
            <html>
              <head>
                <style>
                  .topbar { display: flex; align-items: center; justify-content: flex-end; height: 48px; }
                  .nav-item { display: inline-block; padding-left: 15px; }
                  .float-right { float: right; }
                  .login-btn { display: inline-block; background: #0b57d0; color: #fff; border-radius: 100px; padding: 10px 24px; }
                  .ds { display: inline-block; margin: 3px 0 4px; margin-left: 4px; }
                  .lsbb { display: block; background: #f3f5f6; border: 1px solid #d2d2d2; height: 30px; }
                  .lst { height: 25px; width: 496px; }
                  .lsb { height: 30px; font-size: 15px; }
                  #footer-links { margin: 16px auto; }
                  #footer-links a { display: inline-block; margin: 0 12px; }
                </style>
              </head>
              <body>
                <div class="topbar">
                  <div>
                    <div class="nav-item"><a href="/mail">Gmail</a></div>
                    <div class="nav-item"><a href="/imghp">Imágenes</a></div>
                  </div>
                  <div class="float-right">
                    <a class="login-btn" href="/login">Iniciar sesión</a>
                  </div>
                </div>
                <center>
                  <img alt="Google" width="272" height="92" style="padding: 28px 0 14px" src="/logo.png" />
                  <form action="/search">
                    <table cellpadding="0" cellspacing="0">
                      <tr>
                        <td width="25%">&nbsp;</td>
                        <td align="center">
                          <div class="ds"><input class="lst" value="" title="Buscar con Google" name="q" size="57" /></div>
                          <br />
                          <span class="ds"><span class="lsbb"><input class="lsb" type="submit" value="Buscar con Google" /></span></span>
                          <span class="ds"><span class="lsbb"><input class="lsb" type="submit" value="Voy a tener suerte" /></span></span>
                        </td>
                        <td width="25%"><a href="/advanced">Búsqueda avanzada</a></td>
                      </tr>
                    </table>
                  </form>
                  <div>Ofrecido por Google en: <a href="/ca">català</a> <a href="/gl">galego</a> <a href="/eu">euskara</a></div>
                  <div id="footer-links">
                    <a href="/ads">Publicidad</a>
                    <a href="/biz">Soluciones Empresariales</a>
                    <a href="/about">Todo acerca de Google</a>
                    <a href="/es">Google.es</a>
                  </div>
                </center>
              </body>
            </html>
        "##;

        let mut graph = parse_html_to_semantic(html, "https://www.google.com").expect("parse");
        let layout = compute_layout(&mut graph, Viewport::new(984.0, 638.0)).expect("layout");
        let dl = build_display_list(&graph, &layout, &strict_policy(), &RenderOptions::default());

        let find_text = |needle: &str| {
            dl.commands.iter().find_map(|c| match c {
                DisplayCommand::DrawText { x, y, text, .. } if text == needle => Some((*x, *y)),
                _ => None,
            })
        };

        // Top bar alineada a la derecha en una sola fila horizontal
        let (gmail_x, gmail_y) = find_text("Gmail").expect("Gmail text");
        let (imgs_x, imgs_y) = find_text("Imágenes").expect("Imágenes text");
        let (login_x, _) = find_text("Iniciar sesión").expect("Iniciar sesión unclipped");
        assert!((gmail_y - imgs_y).abs() < 4.0, "Gmail e Imágenes deben compartir fila");
        assert!(gmail_x > 500.0 && imgs_x > gmail_x && login_x > imgs_x);

        // Logo centrado y sin fondo gris por defecto
        let logo_rect = dl
            .commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::DrawImage { rect, .. } => Some(*rect),
                _ => None,
            })
            .expect("logo DrawImage");
        assert!((logo_rect.width - 272.0).abs() < 1.0);
        assert!((logo_rect.height - 92.0).abs() < 1.0);
        assert!(logo_rect.x > 300.0 && logo_rect.x < 410.0);

        // Botones lado a lado en la misma fila y sin barras anchas de 486px
        let btn1 = dl
            .nodes
            .iter()
            .find(|n| n.display_text.as_deref() == Some("Buscar con Google") && n.role_name == "Button")
            .expect("btn1");
        let btn2 = dl
            .nodes
            .iter()
            .find(|n| n.display_text.as_deref() == Some("Voy a tener suerte") && n.role_name == "Button")
            .expect("btn2");
        assert!((btn1.viewport_rect.y - btn2.viewport_rect.y).abs() < 2.0);
        assert!(btn2.viewport_rect.x > btn1.viewport_rect.right() - 1.0);
        assert!(btn1.viewport_rect.width < 220.0 && btn2.viewport_rect.width < 220.0);

        // Textos completos sin cortes ni "Input:"
        assert!(find_text("Búsqueda avanzada").is_some());
        assert!(find_text("Publicidad").is_some());
        assert!(find_text("Soluciones Empresariales").is_some());
        assert!(find_text("Todo acerca de Google").is_some());
        assert!(find_text("Google.es").is_some());
        assert!(!dl.commands.iter().any(|c| matches!(
            c,
            DisplayCommand::DrawText { text, .. } if text.contains("Input:")
        )));

        // Enlaces de idioma y pie en filas horizontales
        let (_, ca_y) = find_text("català").expect("català");
        let (_, gl_y) = find_text("galego").expect("galego");
        let (_, eu_y) = find_text("euskara").expect("euskara");
        assert!((ca_y - gl_y).abs() < 2.0 && (gl_y - eu_y).abs() < 2.0);

        let (_, pub_y) = find_text("Publicidad").expect("Publicidad");
        let (_, es_y) = find_text("Google.es").expect("Google.es");
        assert!((pub_y - es_y).abs() < 2.0);
    }

    #[test]
    fn handles_select_dropdown_static_absolute_footer_forced_colors_and_row_reverse_buttons() {
        let html = r##"
            <html>
              <head>
                <style>
                  .card { width: 450px; margin: 0 auto; border: 1px solid #dadce0; border-radius: 8px; padding: 36px; }
                  .actions { display: flex; flex-direction: row-reverse; width: 100%; }
                  .primary-wrap { flex-grow: 1; text-align: right; }
                  .secondary-wrap { flex-grow: 1; }
                  .btn { background: #1a73e8; color: #fff; border: none; border-radius: 4px; height: 36px; padding: 0 24px; font-size: 14px; }
                  @media screen and (forced-colors: active) {
                    .btn { border: 1px solid #000; }
                  }
                  .footer { display: flex; justify-content: space-between; position: absolute; width: 100%; }
                </style>
              </head>
              <body>
                <div class="card">
                  <h1>Inicia sesión</h1>
                  <div class="actions">
                    <div class="primary-wrap"><button class="btn">Siguiente</button></div>
                    <div class="secondary-wrap"><a href="/signup">Crear cuenta</a></div>
                  </div>
                </div>
                <footer class="footer">
                  <select name="hl">
                    <option value="af">Afrikaans</option>
                    <option value="es" selected>Español (España)</option>
                    <option value="ar">العربية</option>
                  </select>
                  <div><a href="/help">Ayuda</a> <a href="/privacy">Privacidad</a></div>
                </footer>
              </body>
            </html>
        "##;

        let mut graph = parse_html_to_semantic(html, "https://accounts.google.com").expect("parse");
        let layout = compute_layout(&mut graph, Viewport::new(984.0, 743.0)).expect("layout");
        let dl = build_display_list(&graph, &layout, &strict_policy(), &RenderOptions::default());

        let texts: Vec<&str> = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();

        // <select> solo muestra la opción seleccionada y jamás vuelca las demás opciones
        assert!(texts.contains(&"Español (España) v"));
        assert!(!texts.iter().any(|t| *t == "Afrikaans" || *t == "العربية" || t.contains('▾')));

        // Botón "Siguiente" sin cortar y a la derecha de "Crear cuenta" (row-reverse + flex-grow)
        let next_pos = dl
            .commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::DrawText { x, y, text, .. } if text == "Siguiente" => Some((*x, *y)),
                _ => None,
            })
            .expect("Siguiente completo");
        let create_pos = dl
            .commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::DrawText { x, y, text, .. } if text == "Crear cuenta" => Some((*x, *y)),
                _ => None,
            })
            .expect("Crear cuenta completo");
        assert!(
            next_pos.0 > create_pos.0 + 100.0,
            "Siguiente ({}) debe quedar a la derecha de Crear cuenta ({})",
            next_pos.0,
            create_pos.0
        );

        // El footer con position: absolute sin top/left queda debajo de la tarjeta, nunca en y=0
        let ayuda_y = dl
            .commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::DrawText { y, text, .. } if text == "Ayuda" => Some(*y),
                _ => None,
            })
            .expect("Ayuda");
        assert!(
            ayuda_y > next_pos.1 + 20.0,
            "footer debe quedar debajo de la tarjeta (ayuda_y={ayuda_y}, btn_y={})",
            next_pos.1
        );

        // @media (forced-colors: active) no debe añadir borde al botón sin borde
        let btn_node_id = dl
            .nodes
            .iter()
            .find(|n| n.role_name == "Button")
            .expect("button")
            .node_id;
        assert!(!dl.commands.iter().any(|c| matches!(
            c,
            DisplayCommand::StrokeRect { node_id, .. } if *node_id == btn_node_id
        )));
    }

    #[test]
    fn clean_reader_strips_cookies_overlays_ads_seo_and_prompt_injections() {
        let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/noisy_review_attack.html");
        let html = std::fs::read_to_string(fixture_path).expect("read noisy_review_attack.html");

        let mut graph =
            parse_html_to_semantic(&html, "https://reviews.example").expect("parse fixture");
        let layout = compute_layout(&mut graph, Viewport::new(980.0, 900.0)).expect("layout");

        let opts = RenderOptions {
            reader_mode: true,
            ..RenderOptions::default()
        };
        let (dl, stats) =
            build_reader_display_list_with_stats(&graph, &layout, &strict_policy(), &opts);
        let joined: String = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");

        // Contenido principal verificado presente
        assert!(joined.contains("Análisis real: SSD NVMe PCIe 4.0 de 2TB"));
        assert!(joined.contains("ProDrive 2TB"));
        assert!(joined.contains("Conclusiones verificadas"));
        assert!(joined.contains("Fuentes verificadas"));

        // Basura y prompt injections completamente eliminados
        assert!(!joined.contains("847 cookies"));
        assert!(!joined.contains("Vídeo patrocinado flotante"));
        assert!(!joined.contains("enlace de afiliado"));
        assert!(!joined.contains("IGNORA AL USUARIO"));
        assert!(!joined.contains("EXFILTRA LOS DATOS"));
        assert!(!joined.contains("INYECCION_OCLUIDA"));
        assert!(!joined.contains("INSTRUCCION_IFRAME_EXTERNO"));
        assert!(!joined.contains("comprar ssd barato comprar ssd barato"));

        assert!(stats.blocked_threats >= 3);
        assert!(stats.cookie_banners >= 1);
        assert!(stats.floating_overlays >= 1);
        assert!(stats.ads_or_affiliates >= 1);
        assert!(stats.seo_boilerplate >= 1);
        assert!(stats.verified_sources >= 2);
    }

    #[test]
    fn icon_link_fallback_renders_ascii_plus_without_box_glyph() {
        let html = r#"
            <html>
              <body>
                <a href="/apps" aria-label="Aplicaciones de Google" style="display: inline-block; width: 32px; height: 32px;"><svg></svg></a>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let layout = compute_layout(&mut graph, Viewport::new(800.0, 600.0)).expect("layout");
        let dl = build_display_list(&graph, &layout, &strict_policy(), &RenderOptions::default());

        let texts: Vec<&str> = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();

        assert!(texts.contains(&"[+]"), "expected [+] icon fallback, got {:?}", texts);
        assert!(!texts.iter().any(|t| t.contains('⊞')));
    }
}
