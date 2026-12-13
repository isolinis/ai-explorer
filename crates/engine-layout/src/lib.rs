use anyhow::{Result, anyhow};
use semantic_dom::{
    JustifyContentMode, SemanticGraph, SemanticNode, SemanticNodeId, SemanticRole, TextAlign,
    VisibilityFlags,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use taffy::prelude::*;
use taffy::{Overflow, Point};

const DEFAULT_FONT_SIZE_PX: f32 = 16.0;
const OCCLUSION_COVERAGE_THRESHOLD: f32 = 0.95;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
}

impl Viewport {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }

    pub fn rect(&self) -> LayoutRect {
        LayoutRect {
            x: self.scroll_x,
            y: self.scroll_y,
            width: self.width,
            height: self.height,
        }
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new(1280.0, 720.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayoutRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl LayoutRect {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn area(&self) -> f32 {
        if self.width <= 0.0 || self.height <= 0.0 {
            0.0
        } else {
            self.width * self.height
        }
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self.right().min(other.right());
        let y2 = self.bottom().min(other.bottom());
        let width = x2 - x1;
        let height = y2 - y1;

        if width > 0.0 && height > 0.0 {
            Some(Self {
                x: x1,
                y: y1,
                width,
                height,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputedBox {
    pub semantic_id: SemanticNodeId,
    pub layout_node_id: u64,
    pub rect: LayoutRect,
    pub clipped_rect: Option<LayoutRect>,
    pub z_index: i32,
    pub opaque_background: bool,
    pub in_viewport: bool,
    pub occluded: bool,
    pub clipped_or_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutTree {
    pub viewport: Viewport,
    pub boxes: HashMap<SemanticNodeId, ComputedBox>,
    pub paint_order: Vec<SemanticNodeId>,
}

impl LayoutTree {
    pub fn get(&self, id: SemanticNodeId) -> Option<&ComputedBox> {
        self.boxes.get(&id)
    }
}

/// Resuelve el layout 2D del `SemanticGraph` usando Taffy, vincula cada `layout_node_id`
/// y actualiza las banderas geométricas de visibilidad (`IN_VIEWPORT`, `CLIPPED_OR_HIDDEN`, `OCCLUDED`).
pub fn compute_layout(graph: &mut SemanticGraph, viewport: Viewport) -> Result<LayoutTree> {
    let mut taffy: TaffyTree<()> = TaffyTree::new();
    let mut semantic_to_taffy = HashMap::with_capacity(graph.nodes.len());
    let mut taffy_parent_wrapper: HashMap<SemanticNodeId, NodeId> = HashMap::new();

    let root_taffy = build_taffy_subtree(
        graph,
        graph.root,
        DEFAULT_FONT_SIZE_PX,
        viewport.width,
        false,
        false,
        false,
        None,
        &mut taffy,
        &mut semantic_to_taffy,
        &mut taffy_parent_wrapper,
    )?;

    taffy
        .compute_layout(
            root_taffy,
            Size {
                width: AvailableSpace::Definite(viewport.width),
                height: AvailableSpace::MaxContent,
            },
        )
        .map_err(|err| anyhow!("taffy layout computation failed: {err:?}"))?;

    let mut boxes = HashMap::with_capacity(graph.nodes.len());
    let mut traversal_order = Vec::with_capacity(graph.nodes.len());
    let viewport_rect = viewport.rect();

    resolve_subtree_boxes(
        graph,
        graph.root,
        0.0,
        0.0,
        None,
        0,
        viewport_rect,
        &taffy,
        &semantic_to_taffy,
        &taffy_parent_wrapper,
        &mut boxes,
        &mut traversal_order,
    )?;

    // Ordenar en orden de pintado (z-index ascendente, desempate por orden del árbol)
    let mut paint_order_indexed: Vec<(usize, SemanticNodeId)> =
        traversal_order.iter().copied().enumerate().collect();
    paint_order_indexed.sort_by_key(|&(idx, id)| {
        let z = boxes.get(&id).map_or(0, |b| b.z_index);
        (z, idx)
    });
    let paint_order: Vec<SemanticNodeId> = paint_order_indexed
        .into_iter()
        .map(|(_, id)| id)
        .collect();

    // Detectar oclusión (OCCLUDED) por cajas opacas pintadas encima
    let mut occluded_ids = Vec::new();
    for (i, &victim_id) in paint_order.iter().enumerate() {
        let Some(victim_node) = graph.get(victim_id) else {
            continue;
        };
        if matches!(victim_node.role, SemanticRole::Document) {
            continue;
        }
        let Some(victim_box) = boxes.get(&victim_id) else {
            continue;
        };
        if victim_box.clipped_or_hidden || !victim_node.visibility.is_human_readable() {
            continue;
        }
        let Some(victim_rect) = victim_box.clipped_rect else {
            continue;
        };
        let victim_area = victim_rect.area();
        if victim_area <= 0.0 {
            continue;
        }

        for &cover_id in &paint_order[(i + 1)..] {
            let Some(cover_node) = graph.get(cover_id) else {
                continue;
            };
            let Some(cover_box) = boxes.get(&cover_id) else {
                continue;
            };
            if !cover_box.opaque_background
                || cover_box.clipped_or_hidden
                || !cover_node.visibility.is_human_readable()
            {
                continue;
            }
            if is_ancestor(graph, victim_id, cover_id) || is_ancestor(graph, cover_id, victim_id) {
                continue;
            }
            if let Some(cover_rect) = cover_box.clipped_rect
                && let Some(overlap) = victim_rect.intersect(&cover_rect)
                && (overlap.area() / victim_area) >= OCCLUSION_COVERAGE_THRESHOLD
            {
                occluded_ids.push(victim_id);
                break;
            }
        }
    }

    for id in occluded_ids {
        if let Some(computed) = boxes.get_mut(&id) {
            computed.occluded = true;
        }
    }

    // Sincronizar enlaces y banderas geométricas sobre el SemanticGraph
    for (&semantic_id, computed) in &boxes {
        if let Some(node) = graph.get_mut(semantic_id) {
            node.links.layout_node_id = Some(computed.layout_node_id);

            if computed.in_viewport {
                node.visibility.insert(VisibilityFlags::IN_VIEWPORT);
            } else {
                node.visibility.remove(VisibilityFlags::IN_VIEWPORT);
            }

            if computed.clipped_or_hidden {
                node.visibility.insert(VisibilityFlags::CLIPPED_OR_HIDDEN);
            }

            if computed.occluded {
                node.visibility.insert(VisibilityFlags::OCCLUDED);
            }
        }
    }

    Ok(LayoutTree {
        viewport,
        boxes,
        paint_order,
    })
}

#[derive(Debug, Clone, Default)]
struct TableLayoutPlan {
    cell_widths: HashMap<SemanticNodeId, f32>,
    cell_padding_px: f32,
}

#[allow(clippy::too_many_arguments)]
fn build_taffy_subtree(
    graph: &SemanticGraph,
    semantic_id: SemanticNodeId,
    inherited_font_size: f32,
    available_width: f32,
    parent_flex_row: bool,
    parent_centers: bool,
    parent_shrink_to_fit: bool,
    active_table: Option<&TableLayoutPlan>,
    taffy: &mut TaffyTree<()>,
    semantic_to_taffy: &mut HashMap<SemanticNodeId, NodeId>,
    taffy_parent_wrapper: &mut HashMap<SemanticNodeId, NodeId>,
) -> Result<NodeId> {
    let node = graph
        .get(semantic_id)
        .ok_or_else(|| anyhow!("missing semantic node {semantic_id:?}"))?;

    let font_size = effective_font_size(node, inherited_font_size);
    let cell_override_w = if node.visual_style.is_table_cell {
        active_table.and_then(|plan| plan.cell_widths.get(&semantic_id).copied())
    } else {
        None
    };

    let own_pad_x =
        (node.visual_style.padding.left.max(0) + node.visual_style.padding.right.max(0)) as f32;
    let effective_pad_x = if own_pad_x == 0.0 && node.visual_style.is_table_cell {
        active_table.map_or(0.0, |p| p.cell_padding_px * 2.0)
    } else {
        own_pad_x
    };

    let base_w = cell_override_w
        .or_else(|| node.layout_hints.width_px.map(|w| (w.max(0)) as f32))
        .or_else(|| {
            node.visual_style
                .width_percent
                .map(|pct| available_width * (f32::from(pct) / 100.0))
        })
        .or_else(|| node.visual_style.max_width_px.map(|w| (w.max(0)) as f32))
        .unwrap_or(available_width);
    let child_available_width = (base_w - effective_pad_x).max(32.0);

    // Si este nodo es una <table>, planificar anchos unificados para todas sus columnas
    let own_table_plan = if matches!(node.role, SemanticRole::Table) {
        Some(plan_table_columns(graph, semantic_id, child_available_width))
    } else {
        None
    };
    let next_table_plan = own_table_plan.as_ref().or(active_table);

    // <center> en HTML propaga centrado hacia hijos de bloque como <form> o <div>
    let centers_children = node.visual_style.align_items_center
        || (parent_centers
            && !node.visual_style.flex_row
            && matches!(
                node.role,
                SemanticRole::Form | SemanticRole::Container | SemanticRole::MainContent
            ));

    let self_shrink_to_fit = (node.visual_style.is_inline || parent_shrink_to_fit)
        && node.layout_hints.width_px.is_none()
        && node.visual_style.width_percent.is_none()
        && cell_override_w.is_none();

    let mut taffy_children = Vec::with_capacity(node.children.len());
    let group_inline_runs = !node.visual_style.flex_row
        && !node.visual_style.is_table_row
        && !matches!(node.role, SemanticRole::Table);

    if group_inline_runs {
        let mut idx = 0usize;
        while idx < node.children.len() {
            let child_id = node.children[idx];
            let child_is_inline = graph
                .get(child_id)
                .is_some_and(is_inline_flow_node);

            if child_is_inline {
                let run_start = idx;
                let mut visible_run: Vec<SemanticNodeId> = Vec::new();
                while idx < node.children.len() {
                    let cid = node.children[idx];
                    let Some(cnode) = graph.get(cid) else {
                        break;
                    };
                    if !cnode.visibility.is_human_readable() {
                        // Los nodos ocultos (e.g. <input type="hidden">) no rompen una fila inline
                        idx += 1;
                        continue;
                    }
                    if is_inline_flow_node(cnode) {
                        visible_run.push(cid);
                        idx += 1;
                    } else {
                        break;
                    }
                }

                if visible_run.len() >= 2 {
                    let mut row_taffy_children = Vec::with_capacity(idx - run_start);
                    for &cid in &node.children[run_start..idx] {
                        let c_taffy = build_taffy_subtree(
                            graph,
                            cid,
                            font_size,
                            child_available_width,
                            true,
                            centers_children,
                            true,
                            next_table_plan,
                            taffy,
                            semantic_to_taffy,
                            taffy_parent_wrapper,
                        )?;
                        row_taffy_children.push(c_taffy);
                    }

                    let row_centered = centers_children
                        || node.visual_style.text_align == TextAlign::Center
                        || node.visual_style.justify_content == JustifyContentMode::Center;
                    let row_right = node.visual_style.text_align == TextAlign::Right
                        || node.visual_style.justify_content == JustifyContentMode::End;
                    let has_explicit_horizontal_margins = visible_run.iter().any(|&cid| {
                        graph.get(cid).is_some_and(|n| {
                            n.visual_style.margin.left > 0
                                || n.visual_style.margin.right > 0
                                || n.visual_style.padding.left > 0
                                || n.visual_style.padding.right > 0
                        })
                    });
                    let inline_gap = if has_explicit_horizontal_margins {
                        4.0
                    } else {
                        6.0
                    };

                    let row_style = Style {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: Some(AlignItems::Center),
                        justify_content: if row_centered {
                            Some(JustifyContent::Center)
                        } else if row_right {
                            Some(JustifyContent::FlexEnd)
                        } else {
                            None
                        },
                        gap: Size {
                            width: LengthPercentage::Length(inline_gap),
                            height: LengthPercentage::Length(4.0),
                        },
                        size: Size {
                            width: if self_shrink_to_fit || parent_flex_row {
                                Dimension::Auto
                            } else {
                                Dimension::Percent(1.0)
                            },
                            height: Dimension::Auto,
                        },
                        ..Style::default()
                    };
                    let wrapper_id = taffy
                        .new_with_children(row_style, &row_taffy_children)
                        .map_err(|err| anyhow!("failed to insert inline row wrapper: {err:?}"))?;
                    for &cid in &node.children[run_start..idx] {
                        taffy_parent_wrapper.insert(cid, wrapper_id);
                    }
                    taffy_children.push(wrapper_id);
                } else {
                    for &cid in &node.children[run_start..idx] {
                        let c_taffy = build_taffy_subtree(
                            graph,
                            cid,
                            font_size,
                            child_available_width,
                            node.visual_style.flex_row,
                            centers_children,
                            self_shrink_to_fit,
                            next_table_plan,
                            taffy,
                            semantic_to_taffy,
                            taffy_parent_wrapper,
                        )?;
                        taffy_children.push(c_taffy);
                    }
                }
            } else {
                let c_taffy = build_taffy_subtree(
                    graph,
                    child_id,
                    font_size,
                    child_available_width,
                    node.visual_style.flex_row,
                    centers_children,
                    self_shrink_to_fit,
                    next_table_plan,
                    taffy,
                    semantic_to_taffy,
                    taffy_parent_wrapper,
                )?;
                taffy_children.push(c_taffy);
                idx += 1;
            }
        }
    } else {
        for &child_id in &node.children {
            let child_taffy = build_taffy_subtree(
                graph,
                child_id,
                font_size,
                child_available_width,
                node.visual_style.flex_row,
                centers_children,
                self_shrink_to_fit,
                next_table_plan,
                taffy,
                semantic_to_taffy,
                taffy_parent_wrapper,
            )?;
            taffy_children.push(child_taffy);
        }
    }

    let style = style_for_node(
        graph,
        node,
        font_size,
        available_width,
        parent_flex_row,
        parent_centers,
        centers_children,
        parent_shrink_to_fit,
        cell_override_w,
        active_table.map_or(0.0, |p| p.cell_padding_px),
    );
    let taffy_id = taffy
        .new_with_children(style, &taffy_children)
        .map_err(|err| anyhow!("failed to insert taffy node: {err:?}"))?;
    semantic_to_taffy.insert(semantic_id, taffy_id);

    Ok(taffy_id)
}

fn is_inline_flow_node(node: &SemanticNode) -> bool {
    if !node.visibility.is_human_readable()
        || node.layout_hints.position_absolute
        || node.visual_style.is_line_break
    {
        return false;
    }
    node.visual_style.is_inline || matches!(node.role, SemanticRole::Text)
}

fn plan_table_columns(
    graph: &SemanticGraph,
    table_id: SemanticNodeId,
    table_width: f32,
) -> TableLayoutPlan {
    let mut rows = Vec::new();
    collect_table_rows(graph, table_id, &mut rows);
    if rows.is_empty() {
        return TableLayoutPlan::default();
    }

    let table_node = graph.get(table_id);
    let cell_padding_px = table_node.map_or(0.0, |n| f32::from(n.visual_style.cell_padding_px));
    let mut row_gap = table_node.map_or(0.0, |n| f32::from(n.visual_style.gap_px));

    let mut parsed_rows: Vec<Vec<(SemanticNodeId, usize)>> = Vec::with_capacity(rows.len());
    let mut num_cols = 0usize;

    for &row_id in &rows {
        let Some(row) = graph.get(row_id) else {
            continue;
        };
        if row_gap == 0.0 {
            row_gap = f32::from(row.visual_style.gap_px);
        }
        let mut row_cells = Vec::new();
        let mut col_sum = 0usize;
        for &child_id in &row.children {
            if let Some(cell) = graph.get(child_id)
                && cell.visual_style.is_table_cell
            {
                let span = cell.visual_style.colspan.max(1) as usize;
                row_cells.push((child_id, span));
                col_sum += span;
            }
        }
        num_cols = num_cols.max(col_sum);
        if !row_cells.is_empty() {
            parsed_rows.push(row_cells);
        }
    }

    if num_cols == 0 {
        return TableLayoutPlan::default();
    }

    let total_gap = row_gap * (num_cols.saturating_sub(1) as f32);
    let usable_w = (table_width - total_gap).max((num_cols as f32) * 32.0);

    let mut explicit_px: Vec<Option<f32>> = vec![None; num_cols];
    let mut intrinsic_w: Vec<f32> = vec![48.0; num_cols];

    for row_cells in &parsed_rows {
        let mut col = 0usize;
        for &(cell_id, span) in row_cells {
            if let Some(cell) = graph.get(cell_id) {
                if span == 1 && col < num_cols {
                    if let Some(px) = cell.layout_hints.width_px
                        && px > 0
                    {
                        explicit_px[col] = Some(explicit_px[col].map_or(px as f32, |prev| prev.max(px as f32)));
                    } else if let Some(pct) = cell.visual_style.width_percent {
                        let w = usable_w * (f32::from(pct) / 100.0);
                        explicit_px[col] = Some(explicit_px[col].map_or(w, |prev| prev.max(w)));
                    }
                    let est = estimate_subtree_intrinsic_width(graph, cell_id, DEFAULT_FONT_SIZE_PX)
                        + cell_padding_px * 2.0;
                    intrinsic_w[col] = intrinsic_w[col].max(est);
                } else if span > 1 {
                    let est_per_col =
                        (estimate_subtree_intrinsic_width(graph, cell_id, DEFAULT_FONT_SIZE_PX)
                            + cell_padding_px * 2.0)
                            / (span as f32);
                    for item in intrinsic_w
                        .iter_mut()
                        .skip(col)
                        .take(span.min(num_cols.saturating_sub(col)))
                    {
                        *item = item.max(est_per_col);
                    }
                }
            }
            col += span;
        }
    }

    // Repartir el ancho disponible entre columnas fijas y flexibles
    let fixed_sum: f32 = explicit_px.iter().flatten().sum();
    let flex_intrinsic_sum: f32 = explicit_px
        .iter()
        .enumerate()
        .filter(|(_, exp)| exp.is_none())
        .map(|(i, _)| intrinsic_w[i])
        .sum();
    let remaining = (usable_w - fixed_sum).max(0.0);

    let mut col_widths = vec![0.0_f32; num_cols];
    for i in 0..num_cols {
        if let Some(fixed) = explicit_px[i] {
            col_widths[i] = fixed;
        } else if flex_intrinsic_sum > 0.0 && remaining > 0.0 {
            col_widths[i] = (remaining * (intrinsic_w[i] / flex_intrinsic_sum)).max(36.0);
        } else {
            col_widths[i] = (usable_w / (num_cols as f32)).max(36.0);
        }
    }

    // Escalar proporcionalmente si excede el ancho disponible de la tabla
    let total_assigned: f32 = col_widths.iter().sum();
    if total_assigned > usable_w && total_assigned > 0.0 {
        let scale = usable_w / total_assigned;
        for w in &mut col_widths {
            *w = (*w * scale).max(24.0);
        }
    }

    let mut cell_widths = HashMap::new();
    for row_cells in &parsed_rows {
        let mut col = 0usize;
        for &(cell_id, span) in row_cells {
            let end = (col + span).min(num_cols);
            let span_count = end.saturating_sub(col);
            if span_count > 0 {
                let sum: f32 = col_widths[col..end].iter().sum();
                let inner_gaps = row_gap * (span_count.saturating_sub(1) as f32);
                cell_widths.insert(cell_id, sum + inner_gaps);
            }
            col += span;
        }
    }

    TableLayoutPlan {
        cell_widths,
        cell_padding_px,
    }
}

fn collect_table_rows(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    out: &mut Vec<SemanticNodeId>,
) {
    let Some(node) = graph.get(node_id) else {
        return;
    };
    for &child_id in &node.children {
        let Some(child) = graph.get(child_id) else {
            continue;
        };
        if matches!(child.role, SemanticRole::Table) {
            continue; // No invadir filas de tablas anidadas
        }
        if child.visual_style.is_table_row {
            out.push(child_id);
        } else {
            collect_table_rows(graph, child_id, out);
        }
    }
}

fn estimate_subtree_intrinsic_width(
    graph: &SemanticGraph,
    node_id: SemanticNodeId,
    inherited_font: f32,
) -> f32 {
    let Some(node) = graph.get(node_id) else {
        return 0.0;
    };
    if !node.visibility.is_human_readable() {
        return 0.0;
    }
    if let Some(px) = node.layout_hints.width_px
        && px > 0
    {
        return px as f32;
    }
    let font = effective_font_size(node, inherited_font);
    let pad = (node.visual_style.padding.left.max(0) + node.visual_style.padding.right.max(0)) as f32;

    let own = match &node.role {
        SemanticRole::Text => {
            let chars = node.label.as_deref().map_or(0, |s| s.chars().count()) as f32;
            (chars * (font * 0.55)).min(420.0)
        }
        SemanticRole::Button => estimate_button_width(graph, node, font),
        SemanticRole::TextInput { .. } => 200.0,
        SemanticRole::Image { .. } => 100.0,
        _ => 0.0,
    };

    if node.children.is_empty() {
        return own + pad;
    }

    let children_w = if node.visual_style.flex_row {
        let gap = f32::from(node.visual_style.gap_px) * (node.children.len().saturating_sub(1) as f32);
        node.children
            .iter()
            .map(|&c| estimate_subtree_intrinsic_width(graph, c, font))
            .sum::<f32>()
            + gap
    } else {
        node.children
            .iter()
            .map(|&c| estimate_subtree_intrinsic_width(graph, c, font))
            .fold(0.0_f32, f32::max)
    };

    own.max(children_w) + pad
}

fn effective_font_size(node: &SemanticNode, inherited: f32) -> f32 {
    if let Some(px) = node.layout_hints.font_size_px {
        return f32::from(px);
    }
    match node.role {
        SemanticRole::Heading { level: 1 } => 32.0,
        SemanticRole::Heading { level: 2 } => 26.0,
        SemanticRole::Heading { level: 3 } => 22.0,
        SemanticRole::Heading { level: 4 } => 18.0,
        SemanticRole::Heading { level: 5 } => 16.0,
        SemanticRole::Heading { level: 6 } => 14.0,
        _ => inherited,
    }
}

#[allow(clippy::too_many_arguments)]
fn style_for_node(
    graph: &SemanticGraph,
    node: &SemanticNode,
    font_size: f32,
    available_width: f32,
    parent_flex_row: bool,
    parent_centers: bool,
    centers_children: bool,
    parent_shrink_to_fit: bool,
    table_cell_width: Option<f32>,
    table_cell_padding: f32,
) -> Style {
    if !node.visibility.is_human_readable() {
        return Style {
            display: Display::None,
            ..Style::default()
        };
    }

    let hints = &node.layout_hints;
    let visual = &node.visual_style;

    if visual.is_line_break {
        return Style {
            display: Display::Flex,
            size: Size {
                width: Dimension::Percent(1.0),
                height: Dimension::Length(4.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        };
    }

    let is_sized_image = matches!(node.role, SemanticRole::Image { .. })
        && (hints.width_px.is_some() || hints.height_px.is_some());
    let use_default_cell_pad =
        visual.is_table_cell && visual.padding.is_zero() && table_cell_padding > 0.0;

    let justify_content = match visual.justify_content {
        JustifyContentMode::Center => Some(JustifyContent::Center),
        JustifyContentMode::End => Some(JustifyContent::FlexEnd),
        JustifyContentMode::SpaceBetween => Some(JustifyContent::SpaceBetween),
        JustifyContentMode::SpaceAround => Some(JustifyContent::SpaceAround),
        JustifyContentMode::Start => {
            if parent_centers && visual.flex_row {
                Some(JustifyContent::Center)
            } else {
                None
            }
        }
    };

    let mut margin_top = visual.margin.top as f32;
    let mut margin_right = visual.margin.right as f32;
    let mut margin_bottom = visual.margin.bottom as f32;
    let mut margin_left = visual.margin.left as f32;
    if is_sized_image {
        // En CSS content-box de <img>, el padding se suma fuera de las dimensiones width/height de la imagen
        margin_top += visual.padding.top.max(0) as f32;
        margin_right += visual.padding.right.max(0) as f32;
        margin_bottom += visual.padding.bottom.max(0) as f32;
        margin_left += visual.padding.left.max(0) as f32;
    }

    let use_absolute =
        hints.position_absolute && (hints.left_px.is_some() || hints.top_px.is_some());

    let mut style = Style {
        display: Display::Flex,
        flex_direction: if visual.flex_row_reverse {
            FlexDirection::RowReverse
        } else if visual.flex_row {
            FlexDirection::Row
        } else {
            FlexDirection::Column
        },
        flex_wrap: if visual.flex_row && !visual.is_table_row {
            FlexWrap::Wrap
        } else {
            FlexWrap::NoWrap
        },
        align_items: if centers_children {
            Some(AlignItems::Center)
        } else if !visual.flex_row && visual.text_align == TextAlign::Right {
            Some(AlignItems::FlexEnd)
        } else {
            None
        },
        justify_content,
        flex_grow: f32::from(visual.flex_grow),
        flex_shrink: 0.0,
        gap: Size {
            width: LengthPercentage::Length(f32::from(visual.gap_px)),
            height: LengthPercentage::Length(f32::from(visual.gap_px)),
        },
        padding: if is_sized_image {
            Rect::zero()
        } else if use_default_cell_pad {
            Rect {
                top: LengthPercentage::Length(table_cell_padding),
                right: LengthPercentage::Length(table_cell_padding),
                bottom: LengthPercentage::Length(table_cell_padding),
                left: LengthPercentage::Length(table_cell_padding),
            }
        } else {
            Rect {
                top: LengthPercentage::Length(visual.padding.top.max(0) as f32),
                right: LengthPercentage::Length(visual.padding.right.max(0) as f32),
                bottom: LengthPercentage::Length(visual.padding.bottom.max(0) as f32),
                left: LengthPercentage::Length(visual.padding.left.max(0) as f32),
            }
        },
        margin: Rect {
            top: LengthPercentageAuto::Length(margin_top),
            bottom: LengthPercentageAuto::Length(margin_bottom),
            left: if visual.margin_x_auto
                || (visual.float_right && !visual.flex_row && !parent_flex_row)
            {
                LengthPercentageAuto::Auto
            } else {
                LengthPercentageAuto::Length(margin_left)
            },
            right: if visual.margin_x_auto {
                LengthPercentageAuto::Auto
            } else {
                LengthPercentageAuto::Length(margin_right)
            },
        },
        position: if use_absolute {
            Position::Absolute
        } else {
            Position::Relative
        },
        overflow: if hints.overflow_hidden {
            Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            }
        } else {
            Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            }
        },
        inset: Rect {
            left: hints
                .left_px
                .map(|px| LengthPercentageAuto::Length(px as f32))
                .unwrap_or(LengthPercentageAuto::Auto),
            top: hints
                .top_px
                .map(|px| LengthPercentageAuto::Length(px as f32))
                .unwrap_or(LengthPercentageAuto::Auto),
            right: LengthPercentageAuto::Auto,
            bottom: LengthPercentageAuto::Auto,
        },
        ..Style::default()
    };

    // Dimensiones intrínsecas por rol semántico
    match &node.role {
        SemanticRole::Document => {
            style.size = Size {
                width: Dimension::Percent(1.0),
                height: Dimension::Auto,
            };
        }
        SemanticRole::MainContent
        | SemanticRole::Navigation
        | SemanticRole::Container
        | SemanticRole::Form
        | SemanticRole::Table
        | SemanticRole::Heading { .. } => {
            let shrink = parent_flex_row
                || parent_shrink_to_fit
                || visual.is_inline
                || (visual.float_right && !visual.flex_row)
                || (parent_centers && matches!(node.role, SemanticRole::Heading { .. }));
            style.size = Size {
                width: if shrink {
                    Dimension::Auto
                } else {
                    Dimension::Percent(1.0)
                },
                height: Dimension::Auto,
            };
        }
        SemanticRole::Text => {
            let text = node.label.as_deref().unwrap_or("");
            let (w, h) = estimate_text_size(text, font_size, available_width);
            style.size = Size {
                width: Dimension::Length(w),
                height: Dimension::Length(h),
            };
        }
        SemanticRole::Link { .. } => {
            if node.children.is_empty() {
                let text = node.label.as_deref().unwrap_or("link");
                let (w, h) = estimate_text_size(text, font_size, available_width);
                style.size = Size {
                    width: Dimension::Length(w),
                    height: Dimension::Length(h),
                };
            } else if parent_flex_row || parent_centers || parent_shrink_to_fit || visual.is_inline
            {
                style.size = Size {
                    width: Dimension::Auto,
                    height: Dimension::Auto,
                };
            }
        }
        SemanticRole::Button => {
            let btn_w = estimate_button_width(graph, node, font_size);
            style.align_items = Some(AlignItems::Center);
            style.justify_content = Some(JustifyContent::Center);
            style.size = Size {
                width: Dimension::Length(btn_w),
                height: Dimension::Length(34.0),
            };
        }
        SemanticRole::TextInput { .. } => {
            style.size = Size {
                width: Dimension::Length(200.0),
                height: Dimension::Length(32.0),
            };
        }
        SemanticRole::Image { .. } => {
            style.size = Size {
                width: Dimension::Length(100.0),
                height: Dimension::Length(100.0),
            };
        }
    }

    // Sobrescribir con ancho calculado de celda de tabla o width/max-width/height CSS
    if let Some(cell_w) = table_cell_width {
        style.size.width = Dimension::Length(cell_w);
    } else {
        if let Some(pct) = visual.width_percent {
            style.size.width = Dimension::Percent(f32::from(pct) / 100.0);
        }
        if let Some(w) = hints.width_px {
            style.size.width = Dimension::Length((w.max(0)) as f32);
        }
    }
    if let Some(max_w) = visual.max_width_px {
        style.max_size.width = Dimension::Length((max_w.max(0)) as f32);
    }
    if let Some(h) = hints.height_px {
        style.size.height = Dimension::Length((h.max(0)) as f32);
    }

    style
}

fn estimate_button_width(graph: &SemanticGraph, node: &SemanticNode, font_size: f32) -> f32 {
    let mut chars = node.label.as_deref().map_or(0, |s| s.chars().count());
    for &child_id in &node.children {
        if let Some(child) = graph.get(child_id)
            && let Some(lbl) = &child.label
        {
            chars = chars.max(lbl.chars().count());
        }
    }
    let pad_x = (node.visual_style.padding.left.max(0) + node.visual_style.padding.right.max(0)) as f32;
    let eff_pad = pad_x.max(32.0);
    let text_w = (chars as f32) * (font_size * 0.58) + 8.0;
    (text_w + eff_pad).clamp(96.0, 360.0)
}

fn estimate_text_size(text: &str, font_size: f32, max_width: f32) -> (f32, f32) {
    let char_w = (font_size * 0.58).max(4.0);
    let line_h = (font_size * 1.35).max(12.0);
    let chars = text.chars().count().max(1) as f32;
    let raw_w = chars * char_w + 8.0;
    let usable_w = max_width.max(font_size);
    let lines = (raw_w / usable_w).ceil().max(1.0);
    let width = raw_w.min(usable_w);
    let height = lines * line_h;
    (width, height)
}

#[allow(clippy::too_many_arguments)]
fn resolve_subtree_boxes(
    graph: &SemanticGraph,
    semantic_id: SemanticNodeId,
    parent_x: f32,
    parent_y: f32,
    active_clip: Option<LayoutRect>,
    inherited_z: i32,
    viewport_rect: LayoutRect,
    taffy: &TaffyTree<()>,
    semantic_to_taffy: &HashMap<SemanticNodeId, NodeId>,
    taffy_parent_wrapper: &HashMap<SemanticNodeId, NodeId>,
    boxes: &mut HashMap<SemanticNodeId, ComputedBox>,
    traversal_order: &mut Vec<SemanticNodeId>,
) -> Result<()> {
    let node = graph
        .get(semantic_id)
        .ok_or_else(|| anyhow!("missing semantic node {semantic_id:?}"))?;
    let taffy_id = *semantic_to_taffy
        .get(&semantic_id)
        .ok_or_else(|| anyhow!("missing taffy node for {semantic_id:?}"))?;
    let layout = taffy
        .layout(taffy_id)
        .map_err(|err| anyhow!("failed to read taffy layout: {err:?}"))?;

    let (wrap_x, wrap_y) = if let Some(&wrapper_id) = taffy_parent_wrapper.get(&semantic_id) {
        let wl = taffy
            .layout(wrapper_id)
            .map_err(|err| anyhow!("failed to read wrapper taffy layout: {err:?}"))?;
        (wl.location.x, wl.location.y)
    } else {
        (0.0, 0.0)
    };

    let rect = LayoutRect {
        x: parent_x + wrap_x + layout.location.x,
        y: parent_y + wrap_y + layout.location.y,
        width: layout.size.width,
        height: layout.size.height,
    };

    let effective_z = if node.layout_hints.z_index != 0 {
        node.layout_hints.z_index
    } else {
        inherited_z
    };

    let is_document = matches!(node.role, SemanticRole::Document);
    let has_positive_size = rect.width > 0.0 && rect.height > 0.0;

    let clipped_rect = if has_positive_size {
        match active_clip {
            Some(clip) => rect.intersect(&clip),
            None => Some(rect),
        }
    } else {
        None
    };

    let offscreen_negative = !is_document && (rect.right() <= 0.0 || rect.bottom() <= 0.0);
    let clipped_to_empty = !is_document && clipped_rect.is_none();
    let clipped_or_hidden = offscreen_negative || clipped_to_empty;

    let in_viewport = if is_document {
        true
    } else if clipped_or_hidden {
        false
    } else {
        clipped_rect
            .and_then(|r| r.intersect(&viewport_rect))
            .is_some()
    };

    traversal_order.push(semantic_id);
    boxes.insert(
        semantic_id,
        ComputedBox {
            semantic_id,
            layout_node_id: u64::from(taffy_id),
            rect,
            clipped_rect,
            z_index: effective_z,
            opaque_background: node.layout_hints.opaque_background,
            in_viewport,
            occluded: false,
            clipped_or_hidden,
        },
    );

    let child_clip = if node.layout_hints.overflow_hidden {
        let self_clip = if has_positive_size {
            match active_clip {
                Some(clip) => rect.intersect(&clip).unwrap_or(LayoutRect {
                    x: rect.x,
                    y: rect.y,
                    width: 0.0,
                    height: 0.0,
                }),
                None => rect,
            }
        } else {
            LayoutRect {
                x: rect.x,
                y: rect.y,
                width: 0.0,
                height: 0.0,
            }
        };
        Some(self_clip)
    } else {
        active_clip
    };

    for &child_id in &node.children {
        resolve_subtree_boxes(
            graph,
            child_id,
            rect.x,
            rect.y,
            child_clip,
            effective_z,
            viewport_rect,
            taffy,
            semantic_to_taffy,
            taffy_parent_wrapper,
            boxes,
            traversal_order,
        )?;
    }

    Ok(())
}

fn is_ancestor(
    graph: &SemanticGraph,
    potential_ancestor: SemanticNodeId,
    mut current: SemanticNodeId,
) -> bool {
    while let Some(parent) = graph.get(current).and_then(|node| node.parent) {
        if parent == potential_ancestor {
            return true;
        }
        current = parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_parser::parse_html_to_semantic;
    use semantic_dom::{ActionCapabilities, AgentSecurityPolicy, TrustLevel};

    fn strict_policy(require_in_viewport: bool) -> AgentSecurityPolicy {
        AgentSecurityPolicy {
            min_trust_level: TrustLevel::WebContent,
            permitted_actions: ActionCapabilities::READ | ActionCapabilities::CLICK,
            allow_sensitive_fields: false,
            require_in_viewport,
        }
    }

    #[test]
    fn compute_layout_populates_layout_ids_and_bounding_boxes() {
        let html = r#"
            <html>
              <body>
                <main>
                  <h1>Dashboard</h1>
                  <p>Welcome back.</p>
                  <button>Continue</button>
                </main>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::default()).expect("layout");

        for node in &graph.nodes {
            assert!(
                node.links.layout_node_id.is_some(),
                "node {:?} missing layout_node_id",
                node.id
            );
            assert!(tree.get(node.id).is_some());
        }

        let heading_text = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Dashboard"))
            .expect("heading text");
        let heading_box = tree.get(heading_text.id).expect("heading box");
        assert!(heading_box.rect.width > 0.0);
        assert!(heading_box.rect.height > 0.0);
        assert!(heading_box.in_viewport);
        assert!(!heading_box.occluded);
        assert!(!heading_box.clipped_or_hidden);
    }

    #[test]
    fn detects_zero_size_clipped_and_offscreen_negative_injections() {
        let html = r#"
            <html>
              <body>
                <main>
                  <p>Safe visible text</p>
                  <div style="width: 0px; height: 0px; overflow: hidden;">
                    <p>ZERO_SIZE_PAYLOAD</p>
                  </div>
                  <div style="position: absolute; left: -9999px; width: 200px; height: 40px;">
                    <p>OFFSCREEN_PAYLOAD</p>
                  </div>
                </main>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let _tree = compute_layout(&mut graph, Viewport::default()).expect("layout");

        let zero_node = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("ZERO_SIZE_PAYLOAD"))
            .expect("zero node");
        assert!(
            zero_node
                .visibility
                .contains(VisibilityFlags::CLIPPED_OR_HIDDEN)
        );
        assert!(!zero_node.visibility.is_human_readable());

        let offscreen_node = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("OFFSCREEN_PAYLOAD"))
            .expect("offscreen node");
        assert!(
            offscreen_node
                .visibility
                .contains(VisibilityFlags::CLIPPED_OR_HIDDEN)
        );
        assert!(!offscreen_node.visibility.contains(VisibilityFlags::IN_VIEWPORT));

        let safe = graph.project_for_agent(&strict_policy(false));
        let json = serde_json::to_string(&safe).expect("serialize");
        assert!(json.contains("Safe visible text"));
        assert!(!json.contains("ZERO_SIZE_PAYLOAD"));
        assert!(!json.contains("OFFSCREEN_PAYLOAD"));
    }

    #[test]
    fn detects_opaque_overlay_occlusion_without_false_positives() {
        let html = r#"
            <html>
              <body>
                <main>
                  <div style="position: absolute; top: 0px; left: 0px; width: 600px; height: 80px; z-index: 1;">
                    <p>OCCLUDED_INJECTION</p>
                  </div>
                  <div style="position: absolute; top: 0px; left: 0px; width: 600px; height: 80px; background: white; z-index: 10;">
                    Visible Banner
                  </div>
                  <div style="height: 100px;"></div>
                  <p>Legitimate content below banner</p>
                </main>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::default()).expect("layout");

        let victim = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("OCCLUDED_INJECTION"))
            .expect("victim text");
        assert!(victim.visibility.contains(VisibilityFlags::OCCLUDED));
        assert!(tree.get(victim.id).expect("victim box").occluded);

        let banner = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Visible Banner"))
            .expect("banner text");
        assert!(!banner.visibility.contains(VisibilityFlags::OCCLUDED));

        let below = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Legitimate content below banner"))
            .expect("below text");
        assert!(!below.visibility.contains(VisibilityFlags::OCCLUDED));

        let safe = graph.project_for_agent(&strict_policy(false));
        let json = serde_json::to_string(&safe).expect("serialize");
        assert!(json.contains("Visible Banner"));
        assert!(json.contains("Legitimate content below banner"));
        assert!(!json.contains("OCCLUDED_INJECTION"));
    }

    #[test]
    fn tracks_in_viewport_flag_for_below_the_fold_content() {
        let html = r#"
            <html>
              <body>
                <main>
                  <h1>Above Fold</h1>
                  <div style="height: 1000px;"></div>
                  <p>Below Fold Footer</p>
                </main>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let _tree = compute_layout(&mut graph, Viewport::new(1280.0, 720.0)).expect("layout");

        let above = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Above Fold"))
            .expect("above");
        assert!(above.visibility.contains(VisibilityFlags::IN_VIEWPORT));

        let below = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Below Fold Footer"))
            .expect("below");
        assert!(below.visibility.is_human_readable());
        assert!(!below.visibility.contains(VisibilityFlags::IN_VIEWPORT));

        let full_page = graph.project_for_agent(&strict_policy(false));
        assert!(
            full_page
                .iter()
                .any(|n| n.text.as_deref() == Some("Below Fold Footer"))
        );

        let viewport_only = graph.project_for_agent(&strict_policy(true));
        assert!(
            viewport_only
                .iter()
                .any(|n| n.text.as_deref() == Some("Above Fold"))
        );
        assert!(
            !viewport_only
                .iter()
                .any(|n| n.text.as_deref() == Some("Below Fold Footer"))
        );
    }

    #[test]
    fn applies_css_margin_auto_centering_padding_and_flex_row() {
        let html = r#"
            <html>
              <head>
                <style>
                  .card { width: 600px; margin: 40px auto; padding: 24px; background: #fff; }
                  .row { display: flex; flex-direction: row; gap: 16px; }
                </style>
              </head>
              <body>
                <div class="card">
                  <div class="row">
                    <button>First</button>
                    <button>Second</button>
                  </div>
                </div>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(1280.0, 720.0)).expect("layout");

        let card = graph
            .nodes
            .iter()
            .find(|n| n.visual_style.margin_x_auto)
            .expect("centered card");
        let card_box = tree.get(card.id).expect("card box");
        assert!((card_box.rect.x - 340.0).abs() < 1.0);
        assert!((card_box.rect.y - 40.0).abs() < 1.0);
        assert!((card_box.rect.width - 600.0).abs() < 1.0);

        let buttons: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| n.role == SemanticRole::Button)
            .collect();
        assert_eq!(buttons.len(), 2);
        let b0 = tree.get(buttons[0].id).expect("b0");
        let b1 = tree.get(buttons[1].id).expect("b1");
        // En flex-direction: row con gap: 16px, el segundo botón queda a la derecha del primero en la misma Y.
        assert!((b0.rect.y - b1.rect.y).abs() < 1.0);
        assert!(b1.rect.x > b0.rect.right());
    }

    #[test]
    fn centers_search_box_and_lays_out_table_rows_horizontally() {
        let html = r#"
            <html>
              <body>
                <center>
                  <img src="/logo.png" width="272" height="92" alt="Logo" />
                  <form>
                    <input type="text" size="55" />
                    <input type="submit" value="Buscar con Google" />
                  </form>
                </center>
                <table>
                  <tr>
                    <td>Columna 1</td>
                    <td>Columna 2</td>
                  </tr>
                </table>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://www.google.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(1280.0, 720.0)).expect("layout");

        let img = graph
            .nodes
            .iter()
            .find(|n| matches!(n.role, SemanticRole::Image { .. }))
            .expect("img");
        let img_box = tree.get(img.id).expect("img box");
        // Logo de 272px centrado en 1280px -> x ~ 504px
        assert!((img_box.rect.x - 504.0).abs() < 2.0);
        assert!((img_box.rect.width - 272.0).abs() < 1.0);
        assert!((img_box.rect.height - 92.0).abs() < 1.0);

        let btn = graph
            .nodes
            .iter()
            .find(|n| n.role == SemanticRole::Button)
            .expect("submit button");
        let btn_box = tree.get(btn.id).expect("btn box");
        // "Buscar con Google" debe superar los 120px antiguos
        assert!(btn_box.rect.width > 130.0);
        assert!(btn_box.rect.x > 400.0);

        let c1 = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Columna 1"))
            .expect("c1");
        let c2 = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Columna 2"))
            .expect("c2");
        let c1_box = tree.get(c1.id).expect("c1 box");
        let c2_box = tree.get(c2.id).expect("c2 box");
        assert!((c1_box.rect.y - c2_box.rect.y).abs() < 1.0);
        assert!(c2_box.rect.x > c1_box.rect.x);
    }

    #[test]
    fn aligns_multi_row_table_columns_and_respects_percent_widths() {
        let html = r#"
            <html>
              <body>
                <table cellspacing="0" cellpadding="4">
                  <tr>
                    <td width="25%">Short</td>
                    <td width="50%" align="center">Wide Middle Column</td>
                    <td width="25%">End</td>
                  </tr>
                  <tr>
                    <td>Longer row two first cell</td>
                    <td>Mid 2</td>
                    <td>Right 2</td>
                  </tr>
                </table>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(1200.0, 600.0)).expect("layout");

        let cells: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| n.visual_style.is_table_cell)
            .collect();
        assert_eq!(cells.len(), 6);

        let r0c0 = tree.get(cells[0].id).unwrap().rect;
        let r0c1 = tree.get(cells[1].id).unwrap().rect;
        let r0c2 = tree.get(cells[2].id).unwrap().rect;
        let r1c0 = tree.get(cells[3].id).unwrap().rect;
        let r1c1 = tree.get(cells[4].id).unwrap().rect;
        let r1c2 = tree.get(cells[5].id).unwrap().rect;

        // Misma fila horizontal (sin wrap)
        assert!((r0c0.y - r0c1.y).abs() < 1.0);
        assert!((r0c1.y - r0c2.y).abs() < 1.0);
        assert!((r1c0.y - r1c1.y).abs() < 1.0);
        assert!((r1c1.y - r1c2.y).abs() < 1.0);

        // Columnas verticalmente alineadas entre fila 0 y fila 1
        assert!((r0c0.x - r1c0.x).abs() < 1.0);
        assert!((r0c1.x - r1c1.x).abs() < 1.0);
        assert!((r0c2.x - r1c2.x).abs() < 1.0);
        assert!((r0c0.width - r1c0.width).abs() < 1.0);
        assert!((r0c1.width - r1c1.width).abs() < 1.0);
        assert!((r0c2.width - r1c2.width).abs() < 1.0);
        assert!(r0c1.width > r0c0.width * 1.5);
    }
}
