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

    let (blocks, verified_sources, mut stats) = collect_reader_content(graph, policy);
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

enum InlineSegment {
    Text {
        node_id: SemanticNodeId,
        text: String,
    },
    Link {
        node_id: SemanticNodeId,
        text: String,
        href: String,
        clickable: bool,
    },
}

impl InlineSegment {
    fn node_id(&self) -> SemanticNodeId {
        match self {
            Self::Text { node_id, .. } | Self::Link { node_id, .. } => *node_id,
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Text { text, .. } | Self::Link { text, .. } => text.as_str(),
        }
    }
}

#[derive(Default)]
struct CollectState {
    inline_run: Vec<InlineSegment>,
    has_substantive_lead_prose: bool,
    deferred_table_blocks: Vec<ReaderBlock>,
    deferring_table: bool,
}

fn collect_reader_content(
    graph: &SemanticGraph,
    policy: &AgentSecurityPolicy,
) -> (Vec<ReaderBlock>, Vec<(SemanticNodeId, String, String)>, ReaderStats) {
    let mut main_roots = Vec::new();
    collect_top_level_main_content_roots(graph, graph.root, policy, &mut main_roots);

    if !main_roots.is_empty() {
        let mut main_stats = ReaderStats::default();
        let mut main_blocks = Vec::new();
        let mut main_sources = Vec::new();
        let mut state = CollectState::default();

        for &main_id in &main_roots {
            collect_clean_blocks(
                graph,
                main_id,
                policy,
                &mut main_stats,
                &mut main_blocks,
                &mut main_sources,
                &mut state,
            );
            flush_inline_run(&mut main_blocks, &mut state);
        }
        finalize_deferred_tables(&mut main_blocks, &mut state);

        if !main_blocks.is_empty() {
            collect_outer_security_and_noise_stats(
                graph,
                graph.root,
                policy,
                &main_roots,
                &mut main_stats,
            );
            return (main_blocks, main_sources, main_stats);
        }
    }

    let mut stats = ReaderStats::default();
    let mut blocks = Vec::new();
    let mut verified_sources = Vec::new();
    let mut state = CollectState::default();
    collect_clean_blocks(
        graph,
        graph.root,
        policy,
        &mut stats,
        &mut blocks,
        &mut verified_sources,
        &mut state,
    );
    flush_inline_run(&mut blocks, &mut state);
    finalize_deferred_tables(&mut blocks, &mut state);
    (blocks, verified_sources, stats)
}

fn collect_top_level_main_content_roots(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
    out: &mut Vec<SemanticNodeId>,
) {
    let Some(node) = graph.get(node_id) else {
        return;
    };
    if node_id != graph.root {
        if classify_node_status(graph, node_id, policy) != RenderNodeStatus::Allowed
            || !node.noise.is_clean()
        {
            return;
        }
        if matches!(node.role, SemanticRole::MainContent) {
            out.push(node_id);
            return;
        }
    }
    for &child_id in &node.children {
        collect_top_level_main_content_roots(graph, child_id, policy, out);
    }
}

fn collect_outer_security_and_noise_stats(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
    main_roots: &[SemanticNodeId],
    stats: &mut ReaderStats,
) {
    if main_roots.contains(&node_id) {
        return;
    }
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
            record_noise_stats(&node.noise, stats);
            return;
        }
        match &node.role {
            SemanticRole::Navigation => {
                stats.removed_noise_nodes += 1;
                return;
            }
            SemanticRole::Link { href } => {
                let text = collect_clean_text_in_subtree(graph, node_id, policy);
                let label = if text.is_empty() {
                    node.label.as_deref().unwrap_or("")
                } else {
                    text.as_str()
                };
                if is_skip_navigation_link(href, label) {
                    stats.removed_noise_nodes += 1;
                }
                return;
            }
            _ => {}
        }
    }
    for &child_id in &node.children {
        collect_outer_security_and_noise_stats(graph, child_id, policy, main_roots, stats);
    }
}

fn record_noise_stats(noise: &NoiseFlags, stats: &mut ReaderStats) {
    stats.removed_noise_nodes += 1;
    if noise.contains(NoiseFlags::COOKIE_BANNER) {
        stats.cookie_banners += 1;
    }
    if noise.contains(NoiseFlags::FLOATING_OVERLAY) {
        stats.floating_overlays += 1;
    }
    if noise.contains(NoiseFlags::AD_OR_AFFILIATE) {
        stats.ads_or_affiliates += 1;
    }
    if noise.contains(NoiseFlags::SEO_BOILERPLATE) {
        stats.seo_boilerplate += 1;
    }
}

fn collect_clean_blocks(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
    stats: &mut ReaderStats,
    blocks: &mut Vec<ReaderBlock>,
    verified_sources: &mut Vec<(SemanticNodeId, String, String)>,
    state: &mut CollectState,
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
            record_noise_stats(&node.noise, stats);
            return;
        }
        if node.visual_style.is_line_break {
            flush_inline_run(blocks, state);
            return;
        }
    }

    match &node.role {
        SemanticRole::Heading { level } => {
            flush_inline_run(blocks, state);
            if node_id != graph.root {
                stats.allowed_nodes += 1;
            }
            let text = collect_clean_text_in_subtree(graph, node_id, policy);
            if !text.is_empty() {
                push_reader_block(
                    ReaderBlock::Heading {
                        node_id,
                        level: *level,
                        text,
                    },
                    blocks,
                    state,
                );
            }
            return;
        }
        SemanticRole::Link { href } => {
            let text = collect_clean_text_in_subtree(graph, node_id, policy);
            let label = if text.is_empty() {
                normalize_whitespace(node.label.as_deref().unwrap_or(""))
            } else {
                text
            };
            if is_skip_navigation_link(href, &label) {
                stats.removed_noise_nodes += 1;
                return;
            }
            if node_id != graph.root {
                stats.allowed_nodes += 1;
            }
            if !label.is_empty() {
                let clickable = (node.allowed_actions & policy.permitted_actions)
                    .contains(ActionCapabilities::CLICK);
                if (href.starts_with("http://") || href.starts_with("https://"))
                    && !verified_sources.iter().any(|(_, _, h)| h == href)
                {
                    verified_sources.push((node_id, label.clone(), href.clone()));
                }
                state.inline_run.push(InlineSegment::Link {
                    node_id,
                    text: label,
                    href: href.clone(),
                    clickable,
                });
            }
            return;
        }
        SemanticRole::Text => {
            if node_id != graph.root {
                stats.allowed_nodes += 1;
            }
            if let Some(raw_text) = &node.label {
                let normalized = normalize_whitespace(raw_text);
                if !normalized.is_empty() {
                    state.inline_run.push(InlineSegment::Text {
                        node_id,
                        text: normalized,
                    });
                }
            }
            return;
        }
        SemanticRole::Image {
            alt,
            src: Some(src),
        } => {
            flush_inline_run(blocks, state);
            if node_id != graph.root {
                stats.allowed_nodes += 1;
            }
            let width = node.layout_hints.width_px.unwrap_or(240).max(40) as f32;
            let height = node.layout_hints.height_px.unwrap_or(120).max(40) as f32;
            push_reader_block(
                ReaderBlock::Image {
                    node_id,
                    src: src.clone(),
                    alt: alt.clone(),
                    width,
                    height,
                },
                blocks,
                state,
            );
            return;
        }
        SemanticRole::Navigation => {
            flush_inline_run(blocks, state);
            // En Clean Reader, omitimos barras de navegación repetitivas para enfocar el contenido principal
            stats.removed_noise_nodes += 1;
            return;
        }
        SemanticRole::Container if node.visual_style.is_inline => {
            if node_id != graph.root {
                stats.allowed_nodes += 1;
            }
            for &child_id in &node.children {
                collect_clean_blocks(
                    graph,
                    child_id,
                    policy,
                    stats,
                    blocks,
                    verified_sources,
                    state,
                );
            }
            return;
        }
        SemanticRole::Table => {
            flush_inline_run(blocks, state);
            if node_id != graph.root {
                stats.allowed_nodes += 1;
            }
            let started_table_deferral = !state.deferring_table && !state.has_substantive_lead_prose;
            if started_table_deferral {
                state.deferring_table = true;
            }
            for &child_id in &node.children {
                collect_clean_blocks(
                    graph,
                    child_id,
                    policy,
                    stats,
                    blocks,
                    verified_sources,
                    state,
                );
            }
            flush_inline_run(blocks, state);
            if started_table_deferral {
                state.deferring_table = false;
            }
            return;
        }
        _ => {}
    }

    flush_inline_run(blocks, state);
    if node_id != graph.root {
        stats.allowed_nodes += 1;
    }
    for &child_id in &node.children {
        collect_clean_blocks(
            graph,
            child_id,
            policy,
            stats,
            blocks,
            verified_sources,
            state,
        );
    }
    flush_inline_run(blocks, state);
}

fn push_reader_block(
    block: ReaderBlock,
    blocks: &mut Vec<ReaderBlock>,
    state: &mut CollectState,
) {
    if state.deferring_table {
        state.deferred_table_blocks.push(block);
        return;
    }

    let is_substantive_para = matches!(
        &block,
        ReaderBlock::Paragraph { text, .. } if text.chars().count() >= 60
    );
    blocks.push(block);

    if is_substantive_para && !state.has_substantive_lead_prose {
        state.has_substantive_lead_prose = true;
        if !state.deferred_table_blocks.is_empty() {
            blocks.append(&mut state.deferred_table_blocks);
        }
    }
}

fn finalize_deferred_tables(blocks: &mut Vec<ReaderBlock>, state: &mut CollectState) {
    if !state.deferred_table_blocks.is_empty() {
        blocks.append(&mut state.deferred_table_blocks);
    }
}

fn flush_inline_run(blocks: &mut Vec<ReaderBlock>, state: &mut CollectState) {
    if state.inline_run.is_empty() {
        return;
    }
    let segments = std::mem::take(&mut state.inline_run);
    if segments.len() == 1 {
        match segments.into_iter().next().expect("non-empty segments") {
            InlineSegment::Link {
                node_id,
                text,
                href,
                clickable,
            } => {
                if !text.is_empty() {
                    push_reader_block(
                        ReaderBlock::Link {
                            node_id,
                            text,
                            href,
                            clickable,
                        },
                        blocks,
                        state,
                    );
                }
            }
            InlineSegment::Text { node_id, text } => {
                if !text.is_empty() {
                    push_reader_block(ReaderBlock::Paragraph { node_id, text }, blocks, state);
                }
            }
        }
        return;
    }

    let first_node_id = segments[0].node_id();
    let mut joined = String::new();
    for seg in &segments {
        append_inline_segment_text(&mut joined, seg.text());
    }
    if !joined.is_empty() {
        push_reader_block(
            ReaderBlock::Paragraph {
                node_id: first_node_id,
                text: joined,
            },
            blocks,
            state,
        );
    }
}

fn normalize_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn append_inline_segment_text(out: &mut String, seg_text: &str) {
    let normalized = normalize_whitespace(seg_text);
    if normalized.is_empty() {
        return;
    }
    if out.is_empty() {
        out.push_str(&normalized);
        return;
    }

    const NO_SPACE_AFTER: &[char] = &['(', '[', '{', '«', '“', '/', '¡', '¿'];
    const NO_SPACE_BEFORE: &[char] = &[',', '.', ';', ':', '!', '?', ')', ']', '}', '%', '»', '”'];

    let no_space_after_prev = out
        .chars()
        .last()
        .is_some_and(|c| NO_SPACE_AFTER.contains(&c));
    let no_space_before_next = normalized
        .chars()
        .next()
        .is_some_and(|c| NO_SPACE_BEFORE.contains(&c))
        || is_possessive_s(&normalized);

    if !no_space_after_prev && !no_space_before_next {
        out.push(' ');
    }
    out.push_str(&normalized);
}

fn is_possessive_s(s: &str) -> bool {
    let rest = s.strip_prefix("'s").or_else(|| s.strip_prefix("’s"));
    rest.is_some_and(|r| r.chars().next().is_none_or(|c| !c.is_alphanumeric()))
}

fn is_skip_navigation_link(href: &str, label: &str) -> bool {
    let trimmed_href = href.trim();
    let has_fragment = trimmed_href.starts_with('#')
        || trimmed_href
            .split_once('#')
            .is_some_and(|(_, frag)| !frag.is_empty());
    if !has_fragment {
        return false;
    }
    let normalized_label = normalize_whitespace(label).to_lowercase();
    matches!(
        normalized_label.as_str(),
        "ir al contenido"
            | "skip to content"
            | "skip to main content"
            | "jump to navigation"
            | "jump to search"
            | "saltar al contenido"
            | "ir a la navegación"
            | "skip navigation"
    )
}

fn collect_clean_text_in_subtree(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
) -> String {
    let mut out = String::new();
    collect_clean_text_rec(graph, node_id, policy, &mut out);
    out
}

fn collect_clean_text_rec(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    policy: &AgentSecurityPolicy,
    out: &mut String,
) {
    let Some(node) = graph.get(node_id) else {
        return;
    };
    if classify_node_status(graph, node_id, policy) != RenderNodeStatus::Allowed
        || !node.noise.is_clean()
        || node.visual_style.is_line_break
    {
        return;
    }
    if matches!(node.role, SemanticRole::Text)
        && let Some(lbl) = &node.label
    {
        append_inline_segment_text(out, lbl);
    }
    for &child_id in &node.children {
        collect_clean_text_rec(graph, child_id, policy, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_layout::{Viewport, compute_layout};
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
    fn coalesces_inline_links_and_punctuation_into_single_flowing_paragraph() {
        let html = r#"
            <html>
              <body>
                <main>
                  <p>Rust es <a href="/a">multiparadigma</a>, <a href="/b">imperativo</a>, <a href="/c">funcional</a>.</p>
                </main>
              </body>
            </html>
        "#;
        let mut graph = parse_html_to_semantic(html, "https://es.wikipedia.org/wiki/Rust")
            .expect("parse html");
        let layout = compute_layout(&mut graph, Viewport::new(980.0, 900.0)).expect("layout");
        let opts = RenderOptions {
            reader_mode: true,
            ..RenderOptions::default()
        };
        let (dl, stats) =
            build_reader_display_list_with_stats(&graph, &layout, &strict_policy(), &opts);

        let draw_texts: Vec<&str> = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();

        assert!(
            draw_texts
                .iter()
                .any(|t| t.contains("Rust es multiparadigma, imperativo, funcional.")),
            "expected flowing coalesced paragraph, got: {:?}",
            draw_texts
        );
        assert!(
            !draw_texts.iter().any(|t| matches!(t.trim(), "," | ".")),
            "must not emit standalone punctuation lines: {:?}",
            draw_texts
        );
        assert_eq!(stats.verified_sources, 3);
    }

    #[test]
    fn filters_skip_navigation_links_and_prioritizes_main_prose_over_infobox() {
        let html = r##"
            <html>
              <body>
                <a href="#bodyContent">Ir al contenido</a>
                <aside>
                  <a href="https://es.wikipedia.org/wiki/Portal:Comunidad">Portal de la comunidad</a>
                </aside>
                <main id="bodyContent">
                  <h1>Rust</h1>
                  <table>
                    <tr><td>Infobox: Paradigma</td><td>Multiparadigma</td></tr>
                  </table>
                  <p>Rust es un lenguaje de programación compilado de propósito general y seguro en memoria.</p>
                </main>
              </body>
            </html>
        "##;
        let mut graph = parse_html_to_semantic(html, "https://es.wikipedia.org/wiki/Rust")
            .expect("parse html");
        let layout = compute_layout(&mut graph, Viewport::new(980.0, 900.0)).expect("layout");
        let opts = RenderOptions {
            reader_mode: true,
            ..RenderOptions::default()
        };
        let (dl, stats) =
            build_reader_display_list_with_stats(&graph, &layout, &strict_policy(), &opts);

        let positioned_texts: Vec<(f32, &str)> = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { y, text, .. } => Some((*y, text.as_str())),
                _ => None,
            })
            .collect();

        assert!(
            !positioned_texts
                .iter()
                .any(|(_, t)| t.contains("Ir al contenido")),
            "skip-nav link must be filtered out: {:?}",
            positioned_texts
        );
        assert!(
            !positioned_texts
                .iter()
                .any(|(_, t)| t.contains("Portal de la comunidad")),
            "outer sidebar link must be excluded when MainContent is present: {:?}",
            positioned_texts
        );
        assert!(stats.removed_noise_nodes >= 1);

        let h1_y = positioned_texts
            .iter()
            .find(|(_, t)| *t == "Rust")
            .map(|(y, _)| *y)
            .expect("h1 Rust");
        let lead_y = positioned_texts
            .iter()
            .find(|(_, t)| t.contains("Rust es un lenguaje de programación"))
            .map(|(y, _)| *y)
            .expect("lead prose");
        let infobox_y = positioned_texts
            .iter()
            .find(|(_, t)| t.contains("Infobox: Paradigma"))
            .map(|(y, _)| *y)
            .expect("deferred infobox");

        assert!(
            h1_y < lead_y && lead_y < infobox_y,
            "expected Heading ({h1_y}) < Lead Prose ({lead_y}) < Infobox ({infobox_y})"
        );
    }

    #[test]
    fn preserves_separate_paragraphs_and_splits_on_line_breaks() {
        let html = r#"
            <html>
              <body>
                <main>
                  <p>Primer párrafo independiente.</p>
                  <p>Segundo párrafo independiente.</p>
                  <p>Primera línea<br />Segunda línea</p>
                  <p><span style="display: inline;">Texto (<a href="https://example.com/a">uno</a>, <a href="https://example.com/b">dos</a>)</span> — <a href="https://example.com/c">Rust</a>'s safety.</p>
                </main>
              </body>
            </html>
        "#;
        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse html");
        let layout = compute_layout(&mut graph, Viewport::new(980.0, 900.0)).expect("layout");
        let opts = RenderOptions {
            reader_mode: true,
            ..RenderOptions::default()
        };
        let (dl, _) =
            build_reader_display_list_with_stats(&graph, &layout, &strict_policy(), &opts);

        let draw_texts: Vec<&str> = dl
            .commands
            .iter()
            .filter_map(|c| match c {
                DisplayCommand::DrawText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();

        assert!(draw_texts.contains(&"Primer párrafo independiente."));
        assert!(draw_texts.contains(&"Segundo párrafo independiente."));
        assert!(draw_texts.contains(&"Primera línea"));
        assert!(draw_texts.contains(&"Segunda línea"));
        assert!(
            draw_texts
                .iter()
                .any(|t| t.contains("Texto (uno, dos) — Rust's safety.")),
            "expected smart punctuation spacing across inline span & possessive, got: {:?}",
            draw_texts
        );
    }
}
