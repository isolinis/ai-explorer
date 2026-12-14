use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, Vec2, pos2, vec2,
};
use engine_layout::LayoutRect;
use engine_render::{Color, DisplayCommand, DisplayList, RenderNodeStatus, RenderedNodeMeta};
use semantic_dom::SemanticNodeId;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum CanvasInteraction {
    ClickNode(SemanticNodeId),
    SelectInput(SemanticNodeId),
    HumanType {
        node_id: SemanticNodeId,
        text: String,
    },
    HumanSubmitFromInput(SemanticNodeId),
    BlurInput,
    Scroll { delta_x: f32, delta_y: f32 },
}

pub struct FocusedInputState<'a> {
    pub node_id: Option<SemanticNodeId>,
    pub text: &'a mut String,
    pub is_password: bool,
    pub just_focused: &'a mut bool,
}

pub fn render_canvas(
    ui: &mut egui::Ui,
    display_list: &DisplayList,
    selected_node: Option<SemanticNodeId>,
    focused_input: &mut FocusedInputState<'_>,
    textures: &HashMap<String, TextureHandle>,
    failed_images: &HashMap<String, String>,
) -> Vec<CanvasInteraction> {
    let mut interactions = Vec::new();
    let available = ui.available_size();
    let canvas_size = vec2(available.x.max(200.0), available.y.max(200.0));
    let (response, painter) = ui.allocate_painter(canvas_size, Sense::click());
    let origin = response.rect.min;

    // Fondo real de la página (desde <body> CSS o blanco)
    painter.rect_filled(
        response.rect,
        CornerRadius::ZERO,
        to_color32(display_list.page_background),
    );
    painter.rect_stroke(
        response.rect,
        CornerRadius::ZERO,
        Stroke::new(1.0_f32, Color32::from_rgb(203, 213, 225)),
        StrokeKind::Inside,
    );

    let clip_painter = painter.with_clip_rect(response.rect);

    for cmd in &display_list.commands {
        match cmd {
            DisplayCommand::FillRect {
                rect,
                color,
                radius,
                ..
            } => {
                let egui_rect = Rect::from_min_size(
                    origin + vec2(rect.x, rect.y),
                    vec2(rect.width, rect.height),
                );
                let cr = CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8);
                clip_painter.rect_filled(egui_rect, cr, to_color32(*color));
            }
            DisplayCommand::StrokeRect {
                rect,
                stroke,
                radius,
                ..
            } => {
                let egui_rect = Rect::from_min_size(
                    origin + vec2(rect.x, rect.y),
                    vec2(rect.width, rect.height),
                );
                let egui_stroke = Stroke::new(stroke.width, to_color32(stroke.color));
                if stroke.dashed {
                    draw_dashed_rect(&clip_painter, egui_rect, egui_stroke, 6.0, 4.0);
                } else {
                    let cr = CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8);
                    clip_painter.rect_stroke(egui_rect, cr, egui_stroke, StrokeKind::Inside);
                }
            }
            DisplayCommand::DrawText {
                node_id,
                x,
                y,
                text,
                font_size,
                bold,
                color,
            } => {
                if focused_input.node_id == Some(*node_id) {
                    continue;
                }
                let pos = origin + vec2(*x, (*y - *font_size).max(2.0));
                let draw_color = to_color32(*color);
                let font = FontId::proportional(*font_size);
                clip_painter.text(pos, Align2::LEFT_TOP, text, font.clone(), draw_color);
                if *bold {
                    // Emulación sutil de negrita con micro-desplazamiento horizontal en la fuente proporcional por defecto
                    clip_painter.text(
                        pos + vec2(0.6, 0.0),
                        Align2::LEFT_TOP,
                        text,
                        font,
                        draw_color,
                    );
                }
            }
            DisplayCommand::DrawImage {
                rect,
                src,
                alt,
                radius,
                ..
            } => {
                let egui_rect = Rect::from_min_size(
                    origin + vec2(rect.x, rect.y),
                    vec2(rect.width, rect.height),
                );
                if let Some(texture) = textures.get(src) {
                    let fitted = fit_rect_preserving_aspect(egui_rect, texture.size_vec2());
                    clip_painter.image(
                        texture.id(),
                        fitted,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    let img_clip = clip_painter.with_clip_rect(egui_rect.intersect(response.rect));
                    let cr = CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8);
                    img_clip.rect_filled(egui_rect, cr, Color32::from_rgb(226, 232, 240));
                    if egui_rect.width() >= 24.0 && egui_rect.height() >= 18.0 {
                        let label = if let Some(reason) = failed_images.get(src) {
                            let short_alt = alt.as_deref().unwrap_or("image");
                            let short_err: String = reason.chars().take(48).collect();
                            format!("[IMG: {short_alt} — {short_err}]")
                        } else {
                            let hint = alt.as_deref().unwrap_or("loading…");
                            format!("[IMG: {hint}]")
                        };
                        img_clip.text(
                            egui_rect.min + vec2(6.0, 6.0),
                            Align2::LEFT_TOP,
                            label,
                            FontId::proportional(11.0),
                            Color32::from_rgb(71, 85, 105),
                        );
                    }
                }
            }
            DisplayCommand::DrawBadge {
                x,
                y,
                label,
                background,
                foreground,
                ..
            } => {
                let badge_w = (label.chars().count() as f32 * 6.8 + 10.0).max(24.0);
                let badge_rect = Rect::from_min_size(origin + vec2(*x, *y), vec2(badge_w, 16.0));
                clip_painter.rect_filled(badge_rect, CornerRadius::same(3), to_color32(*background));
                clip_painter.text(
                    badge_rect.min + vec2(5.0, 2.0),
                    Align2::LEFT_TOP,
                    label,
                    FontId::monospace(10.5),
                    to_color32(*foreground),
                );
            }
        }
    }

    // Resaltar nodo seleccionado (solo si existe en el DisplayList actual y está Allowed)
    if let Some(sel_rect) = selection_rect_for_node(display_list, selected_node) {
        let r = Rect::from_min_size(
            origin + vec2(sel_rect.x, sel_rect.y),
            vec2(sel_rect.width, sel_rect.height),
        );
        clip_painter.rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(2.0_f32, Color32::from_rgb(37, 99, 235)),
            StrokeKind::Outside,
        );
    }

    // Hover + tooltip de proveniencia y seguridad
    let hovered_meta = response.hover_pos().and_then(|pos| {
        let local = pos - origin;
        hit_test_node(display_list, local.x, local.y)
    });

    if let Some(meta) = hovered_meta {
        let r = Rect::from_min_size(
            origin + vec2(meta.viewport_rect.x, meta.viewport_rect.y),
            vec2(meta.viewport_rect.width, meta.viewport_rect.height),
        );
        let hover_color = if meta.status == RenderNodeStatus::Allowed {
            Color32::from_rgb(14, 165, 233)
        } else {
            Color32::from_rgb(220, 38, 38)
        };
        clip_painter.rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(1.5_f32, hover_color),
            StrokeKind::Outside,
        );

        let hovered_img_src: Option<String> = display_list.commands.iter().find_map(|cmd| {
            if let DisplayCommand::DrawImage { node_id, src, .. } = cmd
                && *node_id == meta.node_id
            {
                Some(src.clone())
            } else {
                None
            }
        });
        let hovered_img_err = hovered_img_src
            .as_deref()
            .and_then(|s| failed_images.get(s).cloned());

        response.clone().on_hover_ui_at_pointer(|ui| {
            ui.strong(format!("#{} {}", meta.node_id.0, meta.role_name));
            ui.label(format!("Status: {}", meta.status.short_tag()));
            ui.label(format!(
                "Box: ({:.0}, {:.0}, {:.0}x{:.0})",
                meta.viewport_rect.x,
                meta.viewport_rect.y,
                meta.viewport_rect.width,
                meta.viewport_rect.height
            ));
            if let Some(text) = &meta.display_text {
                ui.label(format!("Text: {text}"));
            }
            if let Some(src) = &hovered_img_src {
                ui.label(format!("Image src: {src}"));
            }
            if let Some(err) = &hovered_img_err {
                ui.colored_label(Color32::from_rgb(220, 38, 38), format!("Image error: {err}"));
            }
        });
    }

    // Editor interactivo real superpuesto sobre el <input> enfocado para escribir con el teclado físico
    if let Some(focus_id) = focused_input.node_id
        && let Some(meta) = display_list
            .nodes
            .iter()
            .find(|n| n.node_id == focus_id && n.role_name == "TextInput")
    {
        let input_rect = Rect::from_min_size(
            origin + vec2(meta.viewport_rect.x, meta.viewport_rect.y),
            vec2(
                meta.viewport_rect.width.max(60.0),
                meta.viewport_rect.height.max(24.0),
            ),
        );
        clip_painter.rect_filled(input_rect, CornerRadius::same(4), Color32::WHITE);
        clip_painter.rect_stroke(
            input_rect,
            CornerRadius::same(4),
            Stroke::new(2.0_f32, Color32::from_rgb(37, 99, 235)),
            StrokeKind::Inside,
        );

        let inner_rect = input_rect.shrink2(vec2(6.0, 2.0));
        let edit = egui::TextEdit::singleline(focused_input.text)
            .id(egui::Id::new(("canvas_live_input", focus_id.0)))
            .password(focused_input.is_password)
            .frame(false)
            .text_color(Color32::from_rgb(15, 23, 42))
            .vertical_align(egui::Align::Center)
            .hint_text("Escribe aquí y pulsa Enter…");
        let edit_resp = ui.put(inner_rect, edit);
        if *focused_input.just_focused {
            edit_resp.request_focus();
            *focused_input.just_focused = false;
        }
        if edit_resp.changed() {
            interactions.push(CanvasInteraction::HumanType {
                node_id: focus_id,
                text: focused_input.text.clone(),
            });
        }
        if (edit_resp.lost_focus() || edit_resp.has_focus())
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
        {
            interactions.push(CanvasInteraction::HumanSubmitFromInput(focus_id));
        }
    }

    // Clic sobre el canvas
    if response.clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let local = pos - origin;
        if let Some(meta) = hit_test_node(display_list, local.x, local.y) {
            if meta.role_name == "TextInput" {
                interactions.push(CanvasInteraction::SelectInput(meta.node_id));
            } else {
                interactions.push(CanvasInteraction::BlurInput);
                interactions.push(CanvasInteraction::ClickNode(meta.node_id));
            }
        } else {
            interactions.push(CanvasInteraction::BlurInput);
        }
    }

    // Scroll con la rueda del ratón sobre el canvas
    if response.hovered() {
        let scroll_delta = ui.input(|i| i.smooth_scroll_delta);
        if scroll_delta.y.abs() > 0.5 || scroll_delta.x.abs() > 0.5 {
            interactions.push(CanvasInteraction::Scroll {
                delta_x: -scroll_delta.x,
                delta_y: -scroll_delta.y,
            });
        }
    }

    interactions
}

/// Devuelve el rectángulo de selección solo si `selected_node` existe en `display_list.nodes`
/// y su estado es `RenderNodeStatus::Allowed`. Evita resaltar IDs obsoletos o nodos bloqueados.
pub fn selection_rect_for_node(
    display_list: &DisplayList,
    selected_node: Option<SemanticNodeId>,
) -> Option<LayoutRect> {
    let sel_id = selected_node?;
    display_list
        .nodes
        .iter()
        .find(|n| n.node_id == sel_id && n.status == RenderNodeStatus::Allowed)
        .map(|n| n.viewport_rect)
}

/// Resuelve el nodo superior bajo `(x, y)` priorizando elementos interactivos y bloques de seguridad.
pub fn hit_test_node(display_list: &DisplayList, x: f32, y: f32) -> Option<&RenderedNodeMeta> {
    let contains = |meta: &&RenderedNodeMeta| {
        let r = meta.viewport_rect;
        x >= r.x && x <= r.right() && y >= r.y && y <= r.bottom()
    };

    if let Some(found) = display_list.nodes.iter().rev().find(|m| {
        contains(m)
            && (m.role_name == "TextInput"
                || m.interactive
                || m.status != RenderNodeStatus::Allowed)
    }) {
        return Some(found);
    }

    if let Some(found) = display_list.nodes.iter().rev().find(|m| {
        contains(m)
            && !matches!(
                m.role_name.as_str(),
                "MainContent" | "Navigation" | "Container" | "Form"
            )
    }) {
        return Some(found);
    }

    display_list.nodes.iter().rev().find(contains)
}

fn fit_rect_preserving_aspect(bounds: Rect, tex_size: Vec2) -> Rect {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return bounds;
    }
    let scale = (bounds.width() / tex_size.x).min(bounds.height() / tex_size.y);
    let draw_size = vec2(tex_size.x * scale, tex_size.y * scale);
    let offset = (bounds.size() - draw_size) * 0.5;
    Rect::from_min_size(bounds.min + offset, draw_size)
}

fn to_color32(c: Color) -> Color32 {
    let alpha = (c.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, alpha)
}

fn draw_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke, dash: f32, gap: f32) {
    draw_dashed_line(painter, rect.left_top(), rect.right_top(), stroke, dash, gap);
    draw_dashed_line(
        painter,
        rect.right_top(),
        rect.right_bottom(),
        stroke,
        dash,
        gap,
    );
    draw_dashed_line(
        painter,
        rect.right_bottom(),
        rect.left_bottom(),
        stroke,
        dash,
        gap,
    );
    draw_dashed_line(
        painter,
        rect.left_bottom(),
        rect.left_top(),
        stroke,
        dash,
        gap,
    );
}

fn draw_dashed_line(
    painter: &egui::Painter,
    start: Pos2,
    end: Pos2,
    stroke: Stroke,
    dash: f32,
    gap: f32,
) {
    let delta: Vec2 = end - start;
    let total_len = delta.length();
    if total_len <= 0.1 {
        return;
    }
    let dir = delta / total_len;
    let mut dist = 0.0;
    while dist < total_len {
        let seg_end = (dist + dash).min(total_len);
        let p0 = pos2(start.x + dir.x * dist, start.y + dir.y * dist);
        let p1 = pos2(start.x + dir.x * seg_end, start.y + dir.y * seg_end);
        painter.line_segment([p0, p1], stroke);
        dist += dash + gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_layout::{LayoutRect, Viewport};

    fn meta(
        id: usize,
        role: &str,
        rect: LayoutRect,
        interactive: bool,
        status: RenderNodeStatus,
    ) -> RenderedNodeMeta {
        RenderedNodeMeta {
            node_id: SemanticNodeId(id),
            role_name: role.to_string(),
            status,
            viewport_rect: rect,
            interactive,
            display_text: None,
        }
    }

    #[test]
    fn hit_test_prefers_interactive_over_parent_container() {
        let dl = DisplayList {
            viewport: Viewport::default(),
            page_background: Color::rgb(255, 255, 255),
            commands: Vec::new(),
            nodes: vec![
                meta(
                    1,
                    "MainContent",
                    LayoutRect {
                        x: 0.0,
                        y: 0.0,
                        width: 800.0,
                        height: 600.0,
                    },
                    false,
                    RenderNodeStatus::Allowed,
                ),
                meta(
                    5,
                    "Button",
                    LayoutRect {
                        x: 20.0,
                        y: 40.0,
                        width: 120.0,
                        height: 32.0,
                    },
                    true,
                    RenderNodeStatus::Allowed,
                ),
                meta(
                    6,
                    "Text",
                    LayoutRect {
                        x: 24.0,
                        y: 46.0,
                        width: 60.0,
                        height: 20.0,
                    },
                    false,
                    RenderNodeStatus::Allowed,
                ),
            ],
            allowed_count: 3,
            blocked_count: 0,
        };

        let hit = hit_test_node(&dl, 40.0, 50.0).expect("hit");
        assert_eq!(hit.node_id, SemanticNodeId(5));

        let outer = hit_test_node(&dl, 500.0, 400.0).expect("outer hit");
        assert_eq!(outer.node_id, SemanticNodeId(1));

        assert!(hit_test_node(&dl, 950.0, 50.0).is_none());
    }

    #[test]
    fn selection_rect_for_node_allows_only_existing_allowed_nodes() {
        let allowed_rect = LayoutRect {
            x: 20.0,
            y: 40.0,
            width: 120.0,
            height: 32.0,
        };
        let blocked_rect = LayoutRect {
            x: 10.0,
            y: 100.0,
            width: 200.0,
            height: 24.0,
        };
        let dl = DisplayList {
            viewport: Viewport::default(),
            page_background: Color::rgb(255, 255, 255),
            commands: Vec::new(),
            nodes: vec![
                meta(11, "TextInput", allowed_rect, true, RenderNodeStatus::Allowed),
                meta(
                    12,
                    "Text",
                    blocked_rect,
                    false,
                    RenderNodeStatus::BlockedUntrusted,
                ),
                meta(
                    13,
                    "Container",
                    blocked_rect,
                    false,
                    RenderNodeStatus::BlockedHidden,
                ),
            ],
            allowed_count: 1,
            blocked_count: 2,
        };

        assert_eq!(selection_rect_for_node(&dl, None), None);
        assert_eq!(selection_rect_for_node(&dl, Some(SemanticNodeId(999))), None);
        assert_eq!(selection_rect_for_node(&dl, Some(SemanticNodeId(12))), None);
        assert_eq!(selection_rect_for_node(&dl, Some(SemanticNodeId(13))), None);
        assert_eq!(
            selection_rect_for_node(&dl, Some(SemanticNodeId(11))),
            Some(allowed_rect)
        );
    }
}
