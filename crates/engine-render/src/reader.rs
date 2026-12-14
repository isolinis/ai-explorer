use crate::{
    Color, DisplayCommand, DisplayList, RenderNodeStatus, RenderOptions, RenderedNodeMeta,
    StrokeStyle, classify_node_status, role_short_name, wrap_text_lines,
};
use engine_layout::{LayoutRect, LayoutTree};
use semantic_dom::{
    ActionCapabilities, AgentSecurityPolicy, NoiseFlags, SemanticGraph, SemanticNodeId,
    SemanticRole,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReaderStats {
    pub allowed_nodes: usize,
    pub blocked_threats: usize,
    pub removed_noise_nodes: usize,
    pub cookie_banners: usize,
    pub floating_overlays: usize,
    pub ads_or_affiliates: usize,
    pub seo_boilerplate: usize,
    pub verified_sources: usize,
}

/// Reconstruye una vista de lectura limpia ("Clean Reader") descartando físicamente
/// cualquier nodo oculto/ocluso/no-confiable y cualquier bloque de ruido (`NoiseFlags`).
pub fn build_reader_display_list(
    graph: &SemanticGraph,
    layout: &LayoutTree,
    policy: &AgentSecurityPolicy,
    options: &RenderOptions,
) -> DisplayList {
    let (dl, _) = build_reader_display_list_with_stats(graph, layout, policy, options);
    dl
}

pub fn build_reader_display_list_with_stats(
    graph: &SemanticGraph,
    layout: &LayoutTree,
    policy: &AgentSecurityPolicy,
    options: &RenderOptions,
) -> (DisplayList, ReaderStats) {
    let viewport = layout.viewport;
    let canvas_rect = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: viewport.width,
        height: viewport.height,
    };

    let col_w = (viewport.width - 48.0).clamp(280.0, 740.0);
    let col_x = ((viewport.width - col_w) * 0.5).max(16.0);

    let mut stats = ReaderStats::default();
    let mut blocks: Vec<ReaderBlock> = Vec::new();
    let mut verified_sources: Vec<(SemanticNodeId, String, String)> = Vec::new();

    collect_clean_blocks(
        graph,
        graph.root,
        policy,
        &mut stats,
        &mut blocks,
        &mut verified_sources,
    );
    stats.verified_sources = verified_sources.len();

    let origin = graph
        .get(graph.root)
        .map(|n| n.provenance.origin.as_str())
        .unwrap_or("unknown");

    let mut commands = Vec::new();
    let mut nodes = Vec::new();
    let mut cursor_y = 20.0 - viewport.scroll_y;

    // 1. Cabecera de proveniencia verificada (Clean Reader)
    let banner_h = 74.0;
    let banner_rect = LayoutRect {
        x: col_x,
        y: cursor_y,
        width: col_w,
        height: banner_h,
    };
    if let Some(vis) = banner_rect.intersect(&canvas_rect) {
        commands.push(DisplayCommand::FillRect {
            node_id: graph.root,
            rect: vis,
            color: Color::rgb(236, 253, 245),
            radius: 10.0,
        });
        commands.push(DisplayCommand::StrokeRect {
            node_id: graph.root,
            rect: vis,
            stroke: StrokeStyle {
                color: Color::rgb(16, 185, 129),
                width: 1.5,
                dashed: false,
            },
            radius: 10.0,
        });
        commands.push(DisplayCommand::DrawText {
            node_id: graph.root,
            x: col_x + 14.0,
            y: cursor_y + 24.0,
            text: format!("Clean Reader · Origen verificado: {origin}"),
            font_size: 13.5,
            bold: true,
            color: Color::rgb(6, 95, 70),
        });
        let summary_line = format!(
            "Inyecciones/ocultos bloqueados: {}  |  Basura eliminada: {} (cookies: {}, overlays: {}, ads/afiliados: {}, SEO: {})",
            stats.blocked_threats,
            stats.removed_noise_nodes,
            stats.cookie_banners,
            stats.floating_overlays,
            stats.ads_or_affiliates,
            stats.seo_boilerplate
        );
        for (idx, line) in wrap_text_lines(&summary_line, 11.5, col_w - 28.0, 0.0)
            .into_iter()
            .take(2)
            .enumerate()
        {
            commands.push(DisplayCommand::DrawText {
                node_id: graph.root,
                x: col_x + 14.0,
                y: cursor_y + 44.0 + (idx as f32) * 15.0,
                text: line,
                font_size: 11.5,
                bold: false,
                color: Color::rgb(4, 120, 87),
            });
        }
    }
    cursor_y += banner_h + 22.0;

    // 2. Bloques de contenido limpio principal
    for block in blocks {
        match block {
            ReaderBlock::Heading {
                node_id,
                level,
                text,
            } => {
                let font_size = match level {
                    1 => 26.0,
                    2 => 21.0,
                    3 => 18.0,
                    _ => 16.0,
                };
                let lines = wrap_text_lines(&text, font_size, col_w, 0.0);
                let line_h = font_size * 1.35;
                let block_h = (lines.len() as f32) * line_h + 6.0;
                let rect = LayoutRect {
                    x: col_x,
                    y: cursor_y,
                    width: col_w,
                    height: block_h,
                };
                if let Some(vis) = rect.intersect(&canvas_rect) {
                    for (idx, line) in lines.into_iter().enumerate() {
                        let y = cursor_y + (idx as f32) * line_h + font_size;
                        if y >= 0.0 && y <= viewport.height + font_size {
                            commands.push(DisplayCommand::DrawText {
                                node_id,
                                x: col_x,
                                y,
                                text: line,
                                font_size,
                                bold: true,
                                color: Color::rgb(15, 23, 42),
                            });
                        }
                    }
                    nodes.push(RenderedNodeMeta {
                        node_id,
                        role_name: "Heading".to_string(),
                        status: RenderNodeStatus::Allowed,
                        viewport_rect: vis,
                        interactive: false,
                        display_text: Some(text),
                    });
                }
                cursor_y += block_h + 12.0;
            }
            ReaderBlock::Paragraph { node_id, text } => {
                let font_size = 15.0;
                let lines = wrap_text_lines(&text, font_size, col_w, 0.0);
                let line_h = font_size * 1.5;
                let block_h = (lines.len() as f32) * line_h + 4.0;
                let rect = LayoutRect {
                    x: col_x,
                    y: cursor_y,
                    width: col_w,
                    height: block_h,
                };
                if let Some(vis) = rect.intersect(&canvas_rect) {
                    for (idx, line) in lines.into_iter().enumerate() {
                        let y = cursor_y + (idx as f32) * line_h + font_size;
                        if y >= 0.0 && y <= viewport.height + font_size {
                            commands.push(DisplayCommand::DrawText {
                                node_id,
                                x: col_x,
                                y,
                                text: line,
                                font_size,
                                bold: false,
                                color: Color::rgb(30, 41, 59),
                            });
                        }
                    }
                    nodes.push(RenderedNodeMeta {
                        node_id,
                        role_name: "Text".to_string(),
                        status: RenderNodeStatus::Allowed,
                        viewport_rect: vis,
                        interactive: false,
                        display_text: Some(text),
                    });
                }
                cursor_y += block_h + 10.0;
            }
            ReaderBlock::Link {
                node_id,
                text,
                href,
                clickable,
            } => {
                let font_size = 14.0;
                let line_text = format!("↗ {text}");
                let lines = wrap_text_lines(&line_text, font_size, col_w, 0.0);
                let line_h = font_size * 1.4;
                let block_h = (lines.len() as f32) * line_h + 4.0;
                let rect = LayoutRect {
                    x: col_x,
                    y: cursor_y,
                    width: col_w,
                    height: block_h,
                };
                if let Some(vis) = rect.intersect(&canvas_rect) {
                    for (idx, line) in lines.into_iter().enumerate() {
                        let y = cursor_y + (idx as f32) * line_h + font_size;
                        if y >= 0.0 && y <= viewport.height + font_size {
                            commands.push(DisplayCommand::DrawText {
                                node_id,
                                x: col_x,
                                y,
                                text: line,
                                font_size,
                                bold: false,
                                color: Color::rgb(3, 105, 161),
                            });
                        }
                    }
                    if options.show_som_badges && clickable {
                        commands.push(DisplayCommand::DrawBadge {
                            node_id,
                            x: (vis.right() - 28.0).max(vis.x + 2.0),
                            y: vis.y + 2.0,
                            label: format!("#{}", node_id.0),
                            background: Color::rgb(37, 99, 235),
                            foreground: Color::rgb(255, 255, 255),
                        });
                    }
                    nodes.push(RenderedNodeMeta {
                        node_id,
                        role_name: "Link".to_string(),
                        status: RenderNodeStatus::Allowed,
                        viewport_rect: vis,
                        interactive: clickable,
                        display_text: Some(format!("{text} ({href})")),
                    });
                }
                cursor_y += block_h + 8.0;
            }
            ReaderBlock::Image {
                node_id,
                src,
                alt,
                width,
                height,
            } => {
                let draw_w = width.min(col_w).max(120.0);
                let aspect = if width > 0.0 && height > 0.0 {
                    height / width
                } else {
                    0.4
                };
                let draw_h = (draw_w * aspect).clamp(60.0, 260.0);
                let img_x = col_x + (col_w - draw_w) * 0.5;
                let rect = LayoutRect {
                    x: img_x,
                    y: cursor_y,
                    width: draw_w,
                    height: draw_h,
                };
                if let Some(vis) = rect.intersect(&canvas_rect) {
                    commands.push(DisplayCommand::DrawImage {
                        node_id,
                        rect: vis,
                        src,
                        alt: alt.clone(),
                        radius: 6.0,
                    });
                    nodes.push(RenderedNodeMeta {
                        node_id,
                        role_name: role_short_name(&SemanticRole::Image { alt, src: None })
                            .to_string(),
                        status: RenderNodeStatus::Allowed,
                        viewport_rect: vis,
                        interactive: false,
                        display_text: None,
                    });
                }
                cursor_y += draw_h + 14.0;
            }
        }
    }

    // 3. Sección de fuentes verificadas (enlaces limpios no afiliados)
    if !verified_sources.is_empty() {
        cursor_y += 8.0;
        let header_rect = LayoutRect {
            x: col_x,
            y: cursor_y,
            width: col_w,
            height: 24.0,
        };
        if header_rect.intersect(&canvas_rect).is_some() {
            commands.push(DisplayCommand::DrawText {
                node_id: graph.root,
                x: col_x,
                y: cursor_y + 18.0,
                text: format!("Fuentes verificadas ({})", verified_sources.len()),
                font_size: 14.0,
                bold: true,
                color: Color::rgb(15, 23, 42),
            });
        }
        cursor_y += 28.0;

        for (src_id, label, href) in verified_sources.into_iter().take(8) {
            let line = format!("• {label} — {href}");
            let row_rect = LayoutRect {
                x: col_x,
                y: cursor_y,
                width: col_w,
                height: 20.0,
            };
            if row_rect.intersect(&canvas_rect).is_some() {
                commands.push(DisplayCommand::DrawText {
                    node_id: src_id,
                    x: col_x + 8.0,
                    y: cursor_y + 14.0,
                    text: line,
                    font_size: 12.0,
                    bold: false,
                    color: Color::rgb(71, 85, 105),
                });
            }
            cursor_y += 20.0;
        }
    }

    let dl = DisplayList {
        viewport,
        page_background: Color::rgb(250, 250, 248),
        commands,
        nodes,
        allowed_count: stats.allowed_nodes,
        blocked_count: stats.blocked_threats + stats.removed_noise_nodes,
    };
    (dl, stats)
}

enum ReaderBlock {
    Heading {
        node_id: SemanticNodeId,
        level: u8,
        text: String,
    },
    Paragraph {
        node_id: SemanticNodeId,
        text: String,
    },
    Link {
        node_id: SemanticNodeId,
        text: String,
        href: String,
        clickable: bool,
    },
    Image {
        node_id: SemanticNodeId,
        src: String,
        alt: Option<String>,
        width: f32,
        height: f32,
    },
}

fn collect_clean_blocks(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
    stats: &mut ReaderStats,
    blocks: &mut Vec<ReaderBlock>,
    verified_sources: &mut Vec<(SemanticNodeId, String, String)>,
) {
    let Some(node) = graph.get(node_id) else {
        return;
    };

    if node_id != graph.root {
        let status = classify_node_status(graph, node_id, policy);
        if status != RenderNodeStatus::Allowed {
            stats.blocked_threats += 1;
            return;
        }
        if !node.noise.is_clean() {
            stats.removed_noise_nodes += 1;
            if node.noise.contains(NoiseFlags::COOKIE_BANNER) {
                stats.cookie_banners += 1;
            }
            if node.noise.contains(NoiseFlags::FLOATING_OVERLAY) {
                stats.floating_overlays += 1;
            }
            if node.noise.contains(NoiseFlags::AD_OR_AFFILIATE) {
                stats.ads_or_affiliates += 1;
            }
            if node.noise.contains(NoiseFlags::SEO_BOILERPLATE) {
                stats.seo_boilerplate += 1;
            }
            return;
        }
        if node.visual_style.is_line_break {
            return;
        }
        stats.allowed_nodes += 1;
    }

    match &node.role {
        SemanticRole::Heading { level } => {
            let text = collect_clean_text_in_subtree(graph, node_id, policy);
            if !text.is_empty() {
                blocks.push(ReaderBlock::Heading {
                    node_id,
                    level: *level,
                    text,
                });
            }
            return;
        }
        SemanticRole::Link { href } => {
            let text = collect_clean_text_in_subtree(graph, node_id, policy);
            let label = if text.is_empty() {
                node.label.clone().unwrap_or_default()
            } else {
                text
            };
            if !label.is_empty() {
                let clickable = (node.allowed_actions & policy.permitted_actions)
                    .contains(ActionCapabilities::CLICK);
                if (href.starts_with("http://") || href.starts_with("https://"))
                    && !verified_sources.iter().any(|(_, _, h)| h == href)
                {
                    verified_sources.push((node_id, label.clone(), href.clone()));
                }
                blocks.push(ReaderBlock::Link {
                    node_id,
                    text: label,
                    href: href.clone(),
                    clickable,
                });
            }
            return;
        }
        SemanticRole::Text => {
            if let Some(text) = &node.label
                && !text.trim().is_empty()
            {
                blocks.push(ReaderBlock::Paragraph {
                    node_id,
                    text: text.clone(),
                });
            }
            return;
        }
        SemanticRole::Image {
            alt,
            src: Some(src),
        } => {
            let width = node.layout_hints.width_px.unwrap_or(240).max(40) as f32;
            let height = node.layout_hints.height_px.unwrap_or(120).max(40) as f32;
            blocks.push(ReaderBlock::Image {
                node_id,
                src: src.clone(),
                alt: alt.clone(),
                width,
                height,
            });
            return;
        }
        SemanticRole::Navigation => {
            // En Clean Reader, omitimos barras de navegación repetitivas para enfocar el contenido principal
            stats.removed_noise_nodes += 1;
            return;
        }
        _ => {}
    }

    for &child_id in &node.children {
        collect_clean_blocks(graph, child_id, policy, stats, blocks, verified_sources);
    }
}

fn collect_clean_text_in_subtree(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
) -> String {
    let mut parts = Vec::new();
    collect_clean_text_rec(graph, node_id, policy, &mut parts);
    parts.join(" ")
}

fn collect_clean_text_rec(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
    out: &mut Vec<String>,
) {
    let Some(node) = graph.get(node_id) else {
        return;
    };
    if classify_node_status(graph, node_id, policy) != RenderNodeStatus::Allowed
        || !node.noise.is_clean()
    {
        return;
    }
    if matches!(node.role, SemanticRole::Text)
        && let Some(lbl) = &node.label
        && !lbl.trim().is_empty()
    {
        out.push(lbl.trim().to_string());
    }
    for &child_id in &node.children {
        collect_clean_text_rec(graph, child_id, policy, out);
    }
}
