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
    let mut taffy_parent_wrapper: HashMap<SemanticNodeId, Vec<NodeId>> = HashMap::new();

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
    taffy_parent_wrapper: &mut HashMap<SemanticNodeId, Vec<NodeId>>,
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

    let mut base_w = cell_override_w
        .or_else(|| node.layout_hints.width_px.map(|w| (w.max(0)) as f32))
        .or_else(|| {
            node.visual_style
                .width_percent
                .map(|pct| available_width * (f32::from(pct) / 100.0))
        })
        .unwrap_or(available_width);
    if let Some(mw) = node.visual_style.max_width_px.filter(|&w| w > 0) {
        base_w = base_w.min(mw as f32);
    }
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

    let group_inline_runs = !node.visual_style.flex_row
        && !node.visual_style.is_table_row
        && !matches!(node.role, SemanticRole::Table);
    let is_main_vertical_grid = matches!(node.role, SemanticRole::MainContent)
        && node.visual_style.flex_row
        && node.children.len() >= 3
        && node.children.iter().any(|&cid| {
            graph.get(cid).is_some_and(|c| {
                !c.visual_style.is_inline && !matches!(c.role, SemanticRole::Text)
            })
        });
    let effective_flex_row = node.visual_style.flex_row && !is_main_vertical_grid;

    let taffy_children = if group_inline_runs || is_main_vertical_grid {
        build_flow_children(
            graph,
            &node.children,
            node.visual_style.text_align,
            node.visual_style.justify_content,
            font_size,
            child_available_width,
            parent_flex_row,
            centers_children,
            self_shrink_to_fit,
            next_table_plan,
            true,
            taffy,
            semantic_to_taffy,
            taffy_parent_wrapper,
        )?
    } else if effective_flex_row && !node.visual_style.is_table_row {
        build_flex_row_children(
            graph,
            node,
            font_size,
            child_available_width,
            centers_children,
            self_shrink_to_fit,
            next_table_plan,
            taffy,
            semantic_to_taffy,
            taffy_parent_wrapper,
        )?
    } else {
        let mut children = Vec::with_capacity(node.children.len());
        for &child_id in &node.children {
            let child_taffy = build_taffy_subtree(
                graph,
                child_id,
                font_size,
                child_available_width,
                effective_flex_row,
                centers_children,
                self_shrink_to_fit,
                next_table_plan,
                taffy,
                semantic_to_taffy,
                taffy_parent_wrapper,
            )?;
            children.push(child_taffy);
        }
        children
    };

    let mut style = style_for_node(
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
    if is_main_vertical_grid {
        style.flex_direction = FlexDirection::Column;
        style.flex_wrap = FlexWrap::NoWrap;
    } else if effective_flex_row
        && !node.visual_style.is_table_row
        && should_keep_nav_row_single_line(graph, node, font_size, child_available_width)
    {
        style.flex_wrap = FlexWrap::NoWrap;
    }
    let taffy_id = taffy
        .new_with_children(style, &taffy_children)
        .map_err(|err| anyhow!("failed to insert taffy node: {err:?}"))?;
    semantic_to_taffy.insert(semantic_id, taffy_id);

    Ok(taffy_id)
}

#[allow(clippy::too_many_arguments)]
fn build_flex_row_children(
    graph: &SemanticGraph,
    parent: &SemanticNode,
    font_size: f32,
    child_available_width: f32,
    centers_children: bool,
    self_shrink_to_fit: bool,
    next_table_plan: Option<&TableLayoutPlan>,
    taffy: &mut TaffyTree<()>,
    semantic_to_taffy: &mut HashMap<SemanticNodeId, NodeId>,
    taffy_parent_wrapper: &mut HashMap<SemanticNodeId, Vec<NodeId>>,
) -> Result<Vec<NodeId>> {
    let active_children: Vec<SemanticNodeId> = parent
        .children
        .iter()
        .copied()
        .filter(|&cid| {
            graph.get(cid).is_some_and(|c| {
                c.visibility.is_human_readable()
                    && !c.layout_hints.position_absolute
                    && (subtree_has_renderable_content(graph, cid)
                        || c.layout_hints.width_px.is_some()
                        || c.layout_hints.height_px.is_some())
            })
        })
        .collect();

    let n = active_children.len();
    let mut per_child_avail: HashMap<SemanticNodeId, f32> = HashMap::new();
    let mut explicit_taffy_width: HashMap<SemanticNodeId, Dimension> = HashMap::new();
    let mut main_col_layout_mode = false;

    let all_100_percent = n >= 2
        && active_children.iter().all(|&cid| {
            graph
                .get(cid)
                .is_some_and(|c| c.visual_style.width_percent == Some(100))
        });

    if n >= 2 {
        let gap_px = f32::from(parent.visual_style.gap_px);
        let main_idx_opt = active_children
            .iter()
            .position(|&cid| subtree_contains_main_content(graph, cid));

        if let Some(main_idx) = main_idx_opt {
            main_col_layout_mode = true;
            let mut row_cols_count = 1usize;
            let mut sidebar_sum = 0.0_f32;
            for &cid in &active_children[..main_idx] {
                row_cols_count += 1;
                let cnode = graph.get(cid);
                let col_w = cnode
                    .and_then(|c| c.layout_hints.width_px.filter(|&w| w > 0).map(|w| w as f32))
                    .unwrap_or_else(|| {
                        estimate_subtree_intrinsic_width(graph, cid, font_size).clamp(160.0, 220.0)
                    });
                let margin_x = cnode.map_or(0.0, |c| {
                    (c.visual_style.margin.left.max(0) + c.visual_style.margin.right.max(0)) as f32
                });
                sidebar_sum += col_w + margin_x;
                per_child_avail.insert(cid, col_w);
                explicit_taffy_width.insert(cid, Dimension::Length(col_w));
            }
            let row_gaps = gap_px * (row_cols_count.saturating_sub(1) as f32);
            let main_cid = active_children[main_idx];
            let main_margin_x = graph.get(main_cid).map_or(0.0, |c| {
                (c.visual_style.margin.left.max(0) + c.visual_style.margin.right.max(0)) as f32
            });
            let main_w = (child_available_width - sidebar_sum - row_gaps - main_margin_x - 2.0)
                .max(260.0);
            per_child_avail.insert(main_cid, main_w);
            explicit_taffy_width.insert(main_cid, Dimension::Length(main_w));

            for &cid in &active_children[(main_idx + 1)..] {
                if let Some(cnode) = graph.get(cid)
                    && cnode.layout_hints.width_px.is_none()
                    && cnode.visual_style.width_percent.is_none_or(|p| p >= 100)
                {
                    per_child_avail.insert(cid, child_available_width);
                    explicit_taffy_width.insert(cid, Dimension::Percent(1.0));
                }
            }
        } else {
            let total_gap = gap_px * (n.saturating_sub(1) as f32);
            let mut explicit_w: Vec<Option<f32>> = Vec::with_capacity(n);
            let mut intrinsic_w: Vec<f32> = Vec::with_capacity(n);
            let mut is_compact_item: Vec<bool> = Vec::with_capacity(n);

            for &cid in &active_children {
                let Some(cnode) = graph.get(cid) else {
                    explicit_w.push(None);
                    intrinsic_w.push(0.0);
                    is_compact_item.push(true);
                    continue;
                };
                let exp = cnode
                    .layout_hints
                    .width_px
                    .filter(|&w| w > 0)
                    .map(|w| w as f32)
                    .or_else(|| {
                        cnode
                            .visual_style
                            .width_percent
                            .filter(|&pct| pct < 100)
                            .map(|pct| child_available_width * (f32::from(pct) / 100.0))
                    });
                let intr = estimate_subtree_intrinsic_width(graph, cid, font_size);
                let has_block_child = cnode.children.iter().any(|&gc| {
                    graph.get(gc).is_some_and(|g| {
                        g.visibility.is_human_readable()
                            && !g.visual_style.is_inline
                            && !matches!(g.role, SemanticRole::Text)
                    })
                });
                let compact = !has_block_child
                    && cnode.visual_style.width_percent.is_none()
                    && cnode.visual_style.flex_grow == 0
                    && intr <= 220.0;
                explicit_w.push(exp);
                intrinsic_w.push(intr);
                is_compact_item.push(compact);
            }

            let total_est: f32 = (0..n)
                .map(|i| explicit_w[i].unwrap_or(intrinsic_w[i]))
                .sum::<f32>()
                + total_gap;

            if total_est <= child_available_width {
                for (i, &cid) in active_children.iter().enumerate() {
                    let has_pct = graph
                        .get(cid)
                        .is_some_and(|c| c.visual_style.width_percent.is_some_and(|p| p < 100));
                    let w = if has_pct {
                        child_available_width
                    } else if let Some(exp) = explicit_w[i] {
                        exp
                    } else if is_compact_item[i] {
                        child_available_width
                    } else {
                        let other_sum: f32 = (0..n)
                            .filter(|&j| j != i)
                            .map(|j| explicit_w[j].unwrap_or(intrinsic_w[j]))
                            .sum();
                        (child_available_width - other_sum - total_gap).max(160.0)
                    };
                    per_child_avail.insert(cid, w);
                }
            } else {
                let fixed_sum: f32 = explicit_w.iter().flatten().sum::<f32>() + total_gap;
                let compact_sum: f32 = (0..n)
                    .filter(|&i| explicit_w[i].is_none() && is_compact_item[i])
                    .map(|i| intrinsic_w[i])
                    .sum();
                let flex_items: Vec<usize> = (0..n)
                    .filter(|&i| {
                        explicit_w[i].is_none() && !is_compact_item[i] && intrinsic_w[i] > 0.0
                    })
                    .collect();
                let flex_count = flex_items.len();
                let rem = (child_available_width - fixed_sum - compact_sum)
                    .max(160.0 * (flex_count.max(1) as f32));
                let flex_intrinsic_sum: f32 = flex_items
                    .iter()
                    .map(|&i| intrinsic_w[i].max(160.0))
                    .sum();

                for (i, &cid) in active_children.iter().enumerate() {
                    let has_pct = graph
                        .get(cid)
                        .is_some_and(|c| c.visual_style.width_percent.is_some_and(|p| p < 100));
                    let w = if has_pct {
                        child_available_width
                    } else if let Some(exp) = explicit_w[i] {
                        exp
                    } else if is_compact_item[i] {
                        intrinsic_w[i].max(240.0)
                    } else if intrinsic_w[i] <= 0.0 {
                        0.0
                    } else if flex_intrinsic_sum > 0.0 {
                        (rem * (intrinsic_w[i].max(160.0) / flex_intrinsic_sum)).max(160.0)
                    } else {
                        child_available_width
                    };
                    per_child_avail.insert(cid, w);
                }
            }
        }
    }

    let mut compact_nav_pad_scale: Option<f32> = None;
    if !main_col_layout_mode
        && n >= 2
        && should_keep_nav_row_single_line(graph, parent, font_size, child_available_width)
    {
        let gap_px = f32::from(parent.visual_style.gap_px);
        let total_gap = gap_px * (n.saturating_sub(1) as f32);
        let sum_w: f32 = active_children
            .iter()
            .map(|&cid| estimate_subtree_intrinsic_width(graph, cid, font_size))
            .sum::<f32>()
            + total_gap;
        if sum_w > child_available_width || sum_w > 840.0 {
            compact_nav_pad_scale = Some(0.60);
        }
    }

    let mut children = Vec::with_capacity(parent.children.len());
    for &child_id in &parent.children {
        let avail = per_child_avail
            .get(&child_id)
            .copied()
            .unwrap_or(child_available_width);
        let child_taffy = build_taffy_subtree(
            graph,
            child_id,
            font_size,
            avail,
            true,
            centers_children,
            self_shrink_to_fit,
            next_table_plan,
            taffy,
            semantic_to_taffy,
            taffy_parent_wrapper,
        )?;

        if let Some(scale) = compact_nav_pad_scale
            && let Ok(mut c_style) = taffy.style(child_taffy).cloned()
        {
            if let LengthPercentage::Length(pl) = c_style.padding.left
                && pl > 8.0
            {
                c_style.padding.left = LengthPercentage::Length((pl * scale).max(6.0));
            }
            if let LengthPercentage::Length(pr) = c_style.padding.right
                && pr > 8.0
            {
                c_style.padding.right = LengthPercentage::Length((pr * scale).max(6.0));
            }
            c_style.flex_shrink = 1.0;
            let _ = taffy.set_style(child_taffy, c_style);
        }

        if n >= 2
            && let Some(cnode) = graph.get(child_id)
            && cnode.visibility.is_human_readable()
            && !cnode.layout_hints.position_absolute
        {
            if !active_children.contains(&child_id) {
                if let Ok(mut c_style) = taffy.style(child_taffy).cloned() {
                    c_style.display = Display::None;
                    let _ = taffy.set_style(child_taffy, c_style);
                }
            } else if let Some(&forced_dim) = explicit_taffy_width.get(&child_id) {
                if let Ok(mut c_style) = taffy.style(child_taffy).cloned() {
                    c_style.size.width = forced_dim;
                    if main_col_layout_mode && subtree_contains_main_content(graph, child_id) {
                        c_style.flex_grow = 1.0;
                        c_style.flex_shrink = 1.0;
                        c_style.min_size.width = Dimension::Length(0.0);
                    }
                    let _ = taffy.set_style(child_taffy, c_style);
                }
            } else if !cnode.visual_style.is_inline
                && matches!(
                    cnode.role,
                    SemanticRole::Container
                        | SemanticRole::MainContent
                        | SemanticRole::Navigation
                        | SemanticRole::Form
                )
            {
                let has_block_child = cnode.children.iter().any(|&gc| {
                    graph.get(gc).is_some_and(|g| {
                        g.visibility.is_human_readable()
                            && !g.visual_style.is_inline
                            && !matches!(g.role, SemanticRole::Text)
                    })
                });
                let is_flexible_column = cnode.visual_style.width_percent.is_some()
                    || cnode.visual_style.flex_grow > 0
                    || has_block_child;
                if is_flexible_column && let Ok(mut c_style) = taffy.style(child_taffy).cloned() {
                    c_style.flex_shrink = 1.0;
                    c_style.min_size.width = Dimension::Length(0.0);
                    if cnode.visual_style.width_percent == Some(100) && !all_100_percent {
                        c_style.size.width = Dimension::Auto;
                        c_style.flex_grow = c_style.flex_grow.max(1.0);
                    }
                    let _ = taffy.set_style(child_taffy, c_style);
                }
            }
        }

        children.push(child_taffy);
    }

    if main_col_layout_mode
        && let Some(main_pos) = active_children
            .iter()
            .position(|&cid| subtree_contains_main_content(graph, cid))
    {
        let row_sem_ids: Vec<SemanticNodeId> = active_children[..=main_pos].to_vec();
        let row_set: std::collections::HashSet<SemanticNodeId> =
            row_sem_ids.iter().copied().collect();
        let mut row_taffy_nodes = Vec::with_capacity(row_sem_ids.len());
        let mut rest_taffy_nodes = Vec::new();
        for (&cid, &t_id) in parent.children.iter().zip(children.iter()) {
            if row_set.contains(&cid) {
                row_taffy_nodes.push(t_id);
            } else {
                rest_taffy_nodes.push(t_id);
            }
        }
        let row_style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            align_items: Some(AlignItems::FlexStart),
            gap: Size {
                width: LengthPercentage::Length(f32::from(parent.visual_style.gap_px)),
                height: LengthPercentage::Length(0.0),
            },
            size: Size {
                width: Dimension::Percent(1.0),
                height: Dimension::Auto,
            },
            ..Style::default()
        };
        let row_wrapper = taffy
            .new_with_children(row_style, &row_taffy_nodes)
            .map_err(|err| anyhow!("failed to insert main_col row_wrapper: {err:?}"))?;
        for cid in row_sem_ids {
            taffy_parent_wrapper
                .entry(cid)
                .or_default()
                .push(row_wrapper);
        }
        let mut grouped = Vec::with_capacity(1 + rest_taffy_nodes.len());
        grouped.push(row_wrapper);
        grouped.extend(rest_taffy_nodes);
        return Ok(grouped);
    }

    Ok(children)
}

fn should_keep_nav_row_single_line(
    graph: &SemanticGraph,
    node: &SemanticNode,
    font_size: f32,
    available_width: f32,
) -> bool {
    let active: Vec<SemanticNodeId> = node
        .children
        .iter()
        .copied()
        .filter(|&cid| {
            graph.get(cid).is_some_and(|c| {
                c.visibility.is_human_readable()
                    && !c.layout_hints.position_absolute
                    && (subtree_has_renderable_content(graph, cid)
                        || c.layout_hints.width_px.is_some()
                        || c.layout_hints.height_px.is_some())
            })
        })
        .collect();
    if active.len() < 2 {
        return false;
    }
    let mut is_nav_ancestor = matches!(node.role, SemanticRole::Navigation);
    let mut cur_parent = node.parent;
    for _ in 0..3 {
        let Some(pid) = cur_parent else { break };
        let Some(pnode) = graph.get(pid) else { break };
        if matches!(pnode.role, SemanticRole::Navigation) {
            is_nav_ancestor = true;
            break;
        }
        cur_parent = pnode.parent;
    }
    let all_compact = active.iter().all(|&cid| {
        graph.get(cid).is_some_and(|c| {
            let has_multi_block = c.children.iter().any(|&gc| {
                graph.get(gc).is_some_and(|g| {
                    g.visibility.is_human_readable()
                        && !g.visual_style.is_inline
                        && !matches!(g.role, SemanticRole::Text | SemanticRole::Link { .. })
                })
            });
            !has_multi_block
                && c.visual_style.width_percent.is_none()
                && estimate_subtree_intrinsic_width(graph, cid, font_size) <= 220.0
        })
    });
    if !(is_nav_ancestor && all_compact) && !(all_compact && active.len() >= 3) {
        return false;
    }
    let gap = f32::from(node.visual_style.gap_px) * (active.len().saturating_sub(1) as f32);
    let total: f32 = active
        .iter()
        .map(|&cid| estimate_subtree_intrinsic_width(graph, cid, font_size))
        .sum::<f32>()
        + gap;
    if is_nav_ancestor && all_compact {
        return total <= 1400.0;
    }
    total <= available_width * 1.25
}

fn subtree_has_renderable_content(graph: &SemanticGraph, node_id: SemanticNodeId) -> bool {
    let Some(node) = graph.get(node_id) else {
        return false;
    };
    if !node.visibility.is_human_readable() {
        return false;
    }
    if node.visual_style.background_color.is_some() || node.visual_style.border_width_px > 0 {
        return true;
    }
    match &node.role {
        SemanticRole::Text => node.label.as_deref().is_some_and(|s| !s.trim().is_empty()),
        SemanticRole::Image { .. }
        | SemanticRole::TextInput { .. }
        | SemanticRole::Button => true,
        SemanticRole::Link { .. } => {
            node.label.as_deref().is_some_and(|s| !s.trim().is_empty())
                || node
                    .children
                    .iter()
                    .any(|&c| subtree_has_renderable_content(graph, c))
        }
        _ => node
            .children
            .iter()
            .any(|&c| subtree_has_renderable_content(graph, c)),
    }
}

fn subtree_contains_main_content(graph: &SemanticGraph, node_id: SemanticNodeId) -> bool {
    let Some(node) = graph.get(node_id) else {
        return false;
    };
    if !node.visibility.is_human_readable() {
        return false;
    }
    if matches!(node.role, SemanticRole::MainContent) {
        return true;
    }
    node.children
        .iter()
        .any(|&c| subtree_contains_main_content(graph, c))
}

#[allow(clippy::too_many_arguments)]
fn build_flow_children(
    graph: &SemanticGraph,
    slice: &[SemanticNodeId],
    parent_text_align: TextAlign,
    parent_justify: JustifyContentMode,
    font_size: f32,
    child_available_width: f32,
    parent_flex_row: bool,
    centers_children: bool,
    self_shrink_to_fit: bool,
    next_table_plan: Option<&TableLayoutPlan>,
    allow_float_pairing: bool,
    taffy: &mut TaffyTree<()>,
    semantic_to_taffy: &mut HashMap<SemanticNodeId, NodeId>,
    taffy_parent_wrapper: &mut HashMap<SemanticNodeId, Vec<NodeId>>,
) -> Result<Vec<NodeId>> {
    let mut taffy_children = Vec::with_capacity(slice.len());
    let mut idx = 0usize;

    while idx < slice.len() {
        let child_id = slice[idx];

        // Emparejar float: right (e.g. Wikipedia .infobox) junto a los párrafos siguientes
        if allow_float_pairing
            && child_available_width >= 420.0
            && let Some(float_node) = graph.get(child_id)
            && float_node.visibility.is_human_readable()
            && float_node.visual_style.float_right
            && !float_node.visual_style.flex_row
            && !float_node.layout_hints.position_absolute
        {
            let mut end_idx = idx + 1;
            while end_idx < slice.len() {
                if let Some(next_node) = graph.get(slice[end_idx])
                    && next_node.visibility.is_human_readable()
                    && next_node.visual_style.float_right
                    && !next_node.visual_style.flex_row
                    && !next_node.layout_hints.position_absolute
                {
                    break;
                }
                end_idx += 1;
            }

            let has_visible_flow_following = slice[idx + 1..end_idx].iter().any(|&cid| {
                graph.get(cid).is_some_and(|c| {
                    c.visibility.is_human_readable() && !c.layout_hints.position_absolute
                })
            });

            if has_visible_flow_following {
                let float_gap = 16.0_f32;
                let max_float_avail =
                    (child_available_width - 200.0 - float_gap).clamp(160.0, 380.0);
                let mut local_semantic_to_taffy = HashMap::new();
                let mut local_wrappers: HashMap<SemanticNodeId, Vec<NodeId>> = HashMap::new();
                let float_taffy = build_taffy_subtree(
                    graph,
                    child_id,
                    font_size,
                    max_float_avail,
                    true,
                    false,
                    true,
                    next_table_plan,
                    taffy,
                    &mut local_semantic_to_taffy,
                    &mut local_wrappers,
                )?;
                let _ = taffy.compute_layout(
                    float_taffy,
                    Size {
                        width: AvailableSpace::Definite(max_float_avail),
                        height: AvailableSpace::MaxContent,
                    },
                );
                let measured_float_w = taffy
                    .layout(float_taffy)
                    .map(|l| l.size.width)
                    .unwrap_or_else(|_| {
                        estimate_float_width(graph, child_id, font_size, child_available_width)
                    })
                    .max(120.0);
                let left_col_width = child_available_width - measured_float_w - float_gap;

                if left_col_width >= 200.0 {
                    semantic_to_taffy.extend(local_semantic_to_taffy);
                    for (sid, wids) in local_wrappers {
                        taffy_parent_wrapper.entry(sid).or_default().extend(wids);
                    }

                    let mut flow_slice = Vec::new();
                    let mut abs_siblings = Vec::new();
                    for &cid in &slice[idx + 1..end_idx] {
                        if graph
                            .get(cid)
                            .is_some_and(|c| c.layout_hints.position_absolute)
                        {
                            abs_siblings.push(cid);
                        } else {
                            flow_slice.push(cid);
                        }
                    }

                    let left_col_taffy_children = build_flow_children(
                        graph,
                        &flow_slice,
                        parent_text_align,
                        parent_justify,
                        font_size,
                        left_col_width,
                        false,
                        centers_children,
                        false,
                        next_table_plan,
                        false,
                        taffy,
                        semantic_to_taffy,
                        taffy_parent_wrapper,
                    )?;

                    let left_col_style = Style {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        flex_wrap: FlexWrap::NoWrap,
                        align_items: if centers_children {
                            Some(AlignItems::Center)
                        } else {
                            None
                        },
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_size: Size {
                            width: Dimension::Length(0.0),
                            height: Dimension::Auto,
                        },
                        max_size: Size {
                            width: Dimension::Length(left_col_width),
                            height: Dimension::Auto,
                        },
                        size: Size {
                            width: Dimension::Length(left_col_width),
                            height: Dimension::Auto,
                        },
                        ..Style::default()
                    };
                    let left_col_wrapper = taffy
                        .new_with_children(left_col_style, &left_col_taffy_children)
                        .map_err(|err| anyhow!("failed to insert float left_col_wrapper: {err:?}"))?;

                    let row_style = Style {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::NoWrap,
                        align_items: Some(AlignItems::FlexStart),
                        gap: Size {
                            width: LengthPercentage::Length(float_gap),
                            height: LengthPercentage::Length(0.0),
                        },
                        size: Size {
                            width: Dimension::Percent(1.0),
                            height: Dimension::Auto,
                        },
                        ..Style::default()
                    };
                    let row_wrapper = taffy
                        .new_with_children(row_style, &[left_col_wrapper, float_taffy])
                        .map_err(|err| anyhow!("failed to insert float row_wrapper: {err:?}"))?;

                    for &cid in &flow_slice {
                        let entry = taffy_parent_wrapper.entry(cid).or_default();
                        entry.push(left_col_wrapper);
                        entry.push(row_wrapper);
                    }
                    taffy_parent_wrapper
                        .entry(child_id)
                        .or_default()
                        .push(row_wrapper);

                    taffy_children.push(row_wrapper);

                    for abs_cid in abs_siblings {
                        let abs_taffy = build_taffy_subtree(
                            graph,
                            abs_cid,
                            font_size,
                            child_available_width,
                            false,
                            centers_children,
                            self_shrink_to_fit,
                            next_table_plan,
                            taffy,
                            semantic_to_taffy,
                            taffy_parent_wrapper,
                        )?;
                        taffy_children.push(abs_taffy);
                    }

                    idx = end_idx;
                    continue;
                }
                let _ = taffy.remove(float_taffy);
            }
        }

        let child_is_inline = graph.get(child_id).is_some_and(is_inline_flow_node);
        if child_is_inline {
            let run_start = idx;
            let mut visible_run: Vec<SemanticNodeId> = Vec::new();
            while idx < slice.len() {
                let cid = slice[idx];
                let Some(cnode) = graph.get(cid) else {
                    break;
                };
                if !cnode.visibility.is_human_readable() {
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
                let mut visible_taffy_pairs: Vec<(SemanticNodeId, NodeId)> =
                    Vec::with_capacity(visible_run.len());
                for &cid in &slice[run_start..idx] {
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
                    if graph
                        .get(cid)
                        .is_some_and(|n| n.visibility.is_human_readable())
                    {
                        visible_taffy_pairs.push((cid, c_taffy));
                    }
                }

                let row_centered = centers_children
                    || parent_text_align == TextAlign::Center
                    || parent_justify == JustifyContentMode::Center;
                let row_right =
                    parent_text_align == TextAlign::Right || parent_justify == JustifyContentMode::End;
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

                // Aplicar gap condicional entre pares visibles (suprimir junto a '(', ')', ',', '.', ':', ';')
                for pair_idx in 0..visible_taffy_pairs.len().saturating_sub(1) {
                    let (prev_id, prev_taffy) = visible_taffy_pairs[pair_idx];
                    let (curr_id, _) = visible_taffy_pairs[pair_idx + 1];
                    let prev_text = inline_node_edge_text(graph, prev_id);
                    let curr_text = inline_node_edge_text(graph, curr_id);
                    if !should_suppress_inline_gap(&prev_text, &curr_text)
                        && let Ok(mut prev_style) = taffy.style(prev_taffy).cloned()
                        && let LengthPercentageAuto::Length(m) = prev_style.margin.right
                    {
                        prev_style.margin.right = LengthPercentageAuto::Length(m + inline_gap);
                        let _ = taffy.set_style(prev_taffy, prev_style);
                    }
                }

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
                        width: LengthPercentage::Length(0.0),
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
                for &cid in &slice[run_start..idx] {
                    taffy_parent_wrapper
                        .entry(cid)
                        .or_default()
                        .push(wrapper_id);
                }
                taffy_children.push(wrapper_id);
            } else {
                for &cid in &slice[run_start..idx] {
                    let c_taffy = build_taffy_subtree(
                        graph,
                        cid,
                        font_size,
                        child_available_width,
                        false,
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
                false,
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

    Ok(taffy_children)
}

fn estimate_float_width(
    graph: &SemanticGraph,
    float_id: SemanticNodeId,
    font_size: f32,
    available_width: f32,
) -> f32 {
    let Some(node) = graph.get(float_id) else {
        return 260.0;
    };
    if let Some(w) = node.layout_hints.width_px
        && w > 0
    {
        return (w as f32).min(available_width * 0.5);
    }
    if let Some(pct) = node.visual_style.width_percent {
        return (available_width * (f32::from(pct) / 100.0)).min(available_width * 0.5);
    }
    if let Some(mw) = node.visual_style.max_width_px
        && mw > 0
    {
        return (mw as f32).min(available_width * 0.45);
    }
    estimate_subtree_intrinsic_width(graph, float_id, font_size)
        .clamp(160.0, (available_width * 0.42).max(160.0))
}

fn inline_node_edge_text(graph: &SemanticGraph, node_id: SemanticNodeId) -> String {
    let mut out = String::new();
    collect_inline_edge_text_inner(graph, node_id, &mut out);
    out
}

fn collect_inline_edge_text_inner(graph: &SemanticGraph, node_id: SemanticNodeId, out: &mut String) {
    if out.chars().count() >= 64 {
        return;
    }
    let Some(node) = graph.get(node_id) else {
        return;
    };
    if !node.visibility.is_human_readable() {
        return;
    }
    if let Some(lbl) = &node.label
        && !lbl.trim().is_empty()
    {
        out.push_str(lbl.trim());
        return;
    }
    for &cid in &node.children {
        collect_inline_edge_text_inner(graph, cid, out);
        if out.chars().count() >= 64 {
            break;
        }
    }
}

fn should_suppress_inline_gap(prev_text: &str, curr_text: &str) -> bool {
    let prev = prev_text.trim();
    let curr = curr_text.trim();
    let prev_opens = prev.ends_with('(') || prev.ends_with('[') || prev.ends_with('"');
    let curr_closes = curr.starts_with(')')
        || curr.starts_with(']')
        || curr.starts_with(',')
        || curr.starts_with('.')
        || curr.starts_with(':')
        || curr.starts_with(';');
    prev_opens || curr_closes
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
    let mut intrinsic_w: Vec<f32> = vec![24.0; num_cols];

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
        SemanticRole::Text => estimate_text_size(node.label.as_deref().unwrap_or(""), font, 420.0).0,
        SemanticRole::Link { .. } if node.children.is_empty() => {
            estimate_text_size(node.label.as_deref().unwrap_or(""), font, 420.0).0
        }
        SemanticRole::Button => estimate_button_width(graph, node, font),
        SemanticRole::TextInput { input_type, .. } => {
            if input_type == "select" {
                let chars = node.value.as_deref().map_or(10, |v| v.chars().count()) as f32;
                (chars * (font * 0.52) + 28.0).clamp(100.0, 200.0)
            } else {
                200.0
            }
        }
        SemanticRole::Image { .. } => node
            .layout_hints
            .width_px
            .filter(|&w| w > 0)
            .map_or(100.0, |w| w as f32),
        _ => 0.0,
    };

    if node.children.is_empty() {
        return own + pad;
    }

    let children_w = if node.visual_style.flex_row || node.visual_style.is_inline {
        let visible_children: Vec<SemanticNodeId> = node
            .children
            .iter()
            .copied()
            .filter(|&c| {
                graph
                    .get(c)
                    .is_some_and(|cn| cn.visibility.is_human_readable())
            })
            .collect();
        let item_gap = if node.visual_style.flex_row {
            f32::from(node.visual_style.gap_px)
        } else {
            4.0
        };
        let gap = item_gap * (visible_children.len().saturating_sub(1) as f32);
        visible_children
            .iter()
            .map(|&c| estimate_subtree_intrinsic_width(graph, c, font))
            .sum::<f32>()
            + gap
    } else {
        let mut max_w = 0.0_f32;
        let mut i = 0usize;
        while i < node.children.len() {
            let cid = node.children[i];
            if graph.get(cid).is_some_and(is_inline_flow_node) {
                let mut run_w = 0.0_f32;
                let mut run_count = 0usize;
                while i < node.children.len() {
                    let rc = node.children[i];
                    let Some(rnode) = graph.get(rc) else {
                        break;
                    };
                    if !rnode.visibility.is_human_readable() {
                        i += 1;
                        continue;
                    }
                    if is_inline_flow_node(rnode) {
                        run_w += estimate_subtree_intrinsic_width(graph, rc, font);
                        run_count += 1;
                        i += 1;
                    } else {
                        break;
                    }
                }
                if run_count > 1 {
                    run_w += 4.0 * ((run_count - 1) as f32);
                }
                max_w = max_w.max(run_w);
            } else {
                max_w = max_w.max(estimate_subtree_intrinsic_width(graph, cid, font));
                i += 1;
            }
        }
        max_w
    };

    own.max(children_w) + pad
}

fn effective_font_size(node: &SemanticNode, inherited: f32) -> f32 {
    if let Some(px) = node.layout_hints.font_size_px {
        return f32::from(px).clamp(10.0, 36.0);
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
        align_items: if centers_children || (!visual.flex_row && visual.text_align == TextAlign::Center) {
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
        SemanticRole::TextInput { input_type, .. } => {
            let w = if input_type == "select" {
                let chars = node.value.as_deref().map_or(10, |v| v.chars().count()) as f32;
                (chars * (font_size * 0.52) + 28.0).clamp(100.0, 200.0)
            } else {
                200.0
            };
            style.size = Size {
                width: Dimension::Length(w),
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
        let len = Dimension::Length((h.max(0)) as f32);
        if visual.is_table_cell || visual.is_table_row {
            style.min_size.height = len;
        } else {
            style.size.height = len;
        }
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
    let line_h = (font_size * 1.35).max(12.0);
    let char_count = text.chars().count().max(1);
    let width_units: f32 = text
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
    let pad = if char_count <= 2 { 1.5 } else { 4.0 };
    let raw_w = (width_units * font_size).max(4.0) + pad;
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
    taffy_parent_wrapper: &HashMap<SemanticNodeId, Vec<NodeId>>,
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

    let (mut wrap_x, mut wrap_y) = (0.0_f32, 0.0_f32);
    if let Some(wrapper_ids) = taffy_parent_wrapper.get(&semantic_id) {
        for &wrapper_id in wrapper_ids {
            let wl = taffy
                .layout(wrapper_id)
                .map_err(|err| anyhow!("failed to read wrapper taffy layout: {err:?}"))?;
            wrap_x += wl.location.x;
            wrap_y += wl.location.y;
        }
    }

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

    #[test]
    fn hn_header_table_keeps_inline_nav_single_row_without_overlapping_story() {
        let html = r##"
            <html>
              <head>
                <style>
                  .hnname { margin-right: 5px; }
                  .titleline { font-size: 10pt; }
                  .comhead { font-size: 8pt; }
                  a:link { color: #000000; }
                  a:visited { color: #828282; }
                </style>
              </head>
              <body>
                <table width="85%" cellpadding="0" cellspacing="0">
                  <tr>
                    <td bgcolor="#ff6600">
                      <table cellpadding="0" cellspacing="0" width="100%">
                        <tr>
                          <td style="width:18px;padding-right:4px"><img src="/y18.svg" width="18" height="18" /></td>
                          <td style="line-height:12pt; height:10px;">
                            <span class="pagetop">
                              <b class="hnname"><a href="news">Hacker News</a></b>
                              <a href="newest">new</a> | <a href="front">past</a> | <a href="newcomments">comments</a> | <a href="ask">ask</a> | <a href="show">show</a> | <a href="jobs">jobs</a> | <a href="submit">submit</a>
                            </span>
                          </td>
                          <td style="text-align:right;padding-right:4px;">
                            <span class="pagetop"><a href="login">login</a></span>
                          </td>
                        </tr>
                      </table>
                    </td>
                  </tr>
                  <tr style="height:10px"><td></td></tr>
                  <tr>
                    <td>
                      <table cellpadding="0" cellspacing="0">
                        <tr>
                          <td>1.</td>
                          <td>
                            <span class="titleline">
                              <a href="https://vurt.org/post">Google Antigravity CLI: 287 GB written in ~3.5h for a 25 MB background task log</a>
                              <span class="sitebit comhead">(<a href="from?site=github.com"><span class="sitestr">github.com/google-antigravity</span></a>)</span>
                            </span>
                          </td>
                        </tr>
                      </table>
                    </td>
                  </tr>
                </table>
              </body>
            </html>
        "##;

        let mut graph = parse_html_to_semantic(html, "https://news.ycombinator.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(984.0, 743.0)).expect("layout");

        let find_box = |needle: &str| {
            let node = graph
                .nodes
                .iter()
                .find(|n| n.label.as_deref() == Some(needle))
                .unwrap_or_else(|| panic!("missing node '{needle}'"));
            (node, tree.get(node.id).expect("box").rect)
        };

        let (_, hn_rect) = find_box("Hacker News");
        let (_, new_rect) = find_box("new");
        let (_, submit_rect) = find_box("submit");
        let (_, login_rect) = find_box("login");
        let (story_node, story_rect) =
            find_box("Google Antigravity CLI: 287 GB written in ~3.5h for a 25 MB background task log");
        let (_, lparen_rect) = find_box("(");
        let (_, domain_rect) = find_box("github.com/google-antigravity");
        let (_, rparen_rect) = find_box(")");

        // Nav bar stays on a single horizontal row
        assert!((hn_rect.y - new_rect.y).abs() < 4.0);
        assert!((new_rect.y - submit_rect.y).abs() < 4.0);
        assert!((submit_rect.y - login_rect.y).abs() < 4.0);
        assert!(login_rect.x > submit_rect.right());
        assert!(login_rect.x > 650.0, "login should stay near right edge: {login_rect:?}");

        // Story #1 is strictly below the header bar with zero overlap, and black color (#000000)
        assert!(
            story_rect.y >= submit_rect.bottom(),
            "story ({story_rect:?}) overlapped nav ({submit_rect:?})"
        );
        assert_eq!(
            story_node.visual_style.text_color,
            Some(semantic_dom::CssColor::rgb(0, 0, 0))
        );

        // Domain parenthetical renders tightly on the same line without trailing blank space
        assert!((story_rect.y - domain_rect.y).abs() < 4.0);
        assert!(domain_rect.width < 165.0, "domain width inflated: {domain_rect:?}");
        assert!(lparen_rect.width <= 6.5 && rparen_rect.width <= 6.5);
        assert!((domain_rect.x - lparen_rect.right()).abs() < 1.5);
        assert!((rparen_rect.x - domain_rect.right()).abs() < 1.5);
    }

    #[test]
    fn float_right_infobox_places_lead_paragraph_above_the_fold() {
        let html = r##"
            <html>
              <head>
                <style>
                  .mw-jump-link:not(:focus) {
                    display: block;
                    position: absolute;
                    clip: rect(1px, 1px, 1px, 1px);
                    width: 1px;
                    height: 1px;
                    overflow: hidden;
                  }
                  @media screen and (min-width: 1120px) {
                    .mw-page-container-inner {
                      display: grid;
                      column-gap: 24px;
                      grid-template: min-content 1fr min-content / 12.25rem minmax(0, 1fr);
                      grid-template-areas: 'siteNotice siteNotice' 'columnStart pageContent' 'footer footer';
                    }
                  }
                  .vector-column-start { margin-left: -12px; }
                  .infobox { float: right; }
                </style>
              </head>
              <body>
                <a class="mw-jump-link" href="#bodyContent">Ir al contenido</a>
                <div class="mw-page-container-inner">
                  <div class="vector-sitenotice-container">
                    <div id="siteNotice"><!-- CentralNotice --></div>
                  </div>
                  <div class="vector-column-start">
                    <p>Contenido</p>
                  </div>
                  <div class="mw-content-container">
                    <main id="content" class="mw-body">
                      <h1>Rust (lenguaje de programación)</h1>
                      <div class="mw-parser-output">
                        <table class="infobox">
                          <tr><td colspan="2"><img src="/clippy.png" width="320" height="247" alt="Clippy" /></td></tr>
                          <tr><td>Desarrollador</td><td>Fundación Rust</td></tr>
                          <tr><td>Lanzamiento</td><td>2010</td></tr>
                        </table>
                        <p>Rust es un lenguaje de programación compilado, de propósito general y multiparadigma diseñado para ofrecer seguridad en memoria y alto rendimiento.</p>
                        <p>Es ampliamente utilizado en sistemas y WebAssembly.</p>
                      </div>
                    </main>
                  </div>
                  <div class="mw-footer-container">
                    <footer><p>Wikipedia footer</p></footer>
                  </div>
                </div>
              </body>
            </html>
        "##;

        let mut graph = parse_html_to_semantic(html, "https://es.wikipedia.org").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(984.0, 743.0)).expect("layout");

        assert!(
            !graph
                .nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Ir al contenido")
                    && n.visibility.is_human_readable())
        );

        let toc = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Contenido"))
            .expect("toc");
        let heading = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Rust (lenguaje de programación)"))
            .expect("heading");
        let lead = graph
            .nodes
            .iter()
            .find(|n| {
                n.label
                    .as_deref()
                    .is_some_and(|s| s.contains("lenguaje de programación compilado"))
            })
            .expect("lead");
        let infobox = graph
            .nodes
            .iter()
            .find(|n| n.visual_style.float_right)
            .expect("infobox");

        let toc_rect = tree.get(toc.id).unwrap().rect;
        let heading_rect = tree.get(heading.id).unwrap().rect;
        let lead_rect = tree.get(lead.id).unwrap().rect;
        let infobox_rect = tree.get(infobox.id).unwrap().rect;

        // Main content sits to the right of sidebar column, not stacked below
        assert!(heading_rect.x > toc_rect.right());
        assert!(heading_rect.y < 120.0);

        // Lead paragraph sits above the fold beside the float: right infobox without overlapping it
        assert!(lead_rect.y < 250.0, "lead paragraph should be above the fold: {lead_rect:?}");
        assert!(
            lead_rect.right() <= infobox_rect.x + 1.0,
            "lead paragraph ({lead_rect:?}) overlapped infobox ({infobox_rect:?})"
        );
        assert!(infobox_rect.width >= 320.0, "infobox should preserve 320px image width: {infobox_rect:?}");
        assert!(lead_rect.y < infobox_rect.bottom());
    }

    #[test]
    fn rust_lang_nav_stays_single_row_and_hero_spacing_is_compact() {
        let html = r#"
            <html>
              <head>
                <style>
                  html { font-size: 75%; }
                  .flex { display: flex; }
                  .flex-row { flex-direction: row; }
                  .w-100 { width: 100%; }
                  @media screen and (min-width: 30em) and (max-width: 60em) {
                    .nav li { padding: 0 4rem; }
                  }
                  @media screen and (min-width: 60em) {
                    .w-auto-l { width: auto; }
                    .w-75-l { width: 75%; }
                    .w-25-l { width: 25%; }
                    .ph3-ns { padding-left: 1rem; padding-right: 1rem; }
                  }
                  .cta-btn { display: flex; justify-content: center; align-items: center; background: #ffc832; padding: 16px; font-size: 2rem; width: 100%; }
                  header h2 { font-size: 4.2rem; }
                </style>
              </head>
              <body>
                <nav class="flex flex-row">
                  <a href="/"><img src="/logo.svg" width="60" height="40" alt="Rust" /></a>
                  <ul class="nav flex flex-row">
                    <li class="w-100 w-auto-l ph3-ns"><a href="/install">Install</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/learn">Learn</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/playground">Playground</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/tools">Tools</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/governance">Governance</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/funding">Funding</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/community">Community</a></li>
                    <li class="w-100 w-auto-l ph3-ns"><a href="/blog">Blog</a></li>
                  </ul>
                  <select><option selected>English (en-US)</option></select>
                </nav>
                <header>
                  <div class="flex flex-row">
                    <div class="w-100 w-75-l">
                      <h1>Rust</h1>
                      <h2>A language empowering everyone to build reliable and efficient software.</h2>
                    </div>
                    <div class="w-100 w-25-l">
                      <a class="cta-btn" href="/learn/get-started">Get Started</a>
                    </div>
                  </div>
                </header>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://www.rust-lang.org").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(984.0, 743.0)).expect("layout");

        let install = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Install"))
            .unwrap();
        let playground = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Playground"))
            .unwrap();
        let blog = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Blog"))
            .unwrap();
        let select_node = graph
            .nodes
            .iter()
            .find(|n| matches!(n.role, SemanticRole::TextInput { .. }))
            .unwrap();
        let install_rect = tree.get(install.id).unwrap().rect;
        let playground_rect = tree.get(playground.id).unwrap().rect;
        let blog_rect = tree.get(blog.id).unwrap().rect;
        let select_rect = tree.get(select_node.id).unwrap().rect;

        assert!((install_rect.y - playground_rect.y).abs() < 2.0);
        assert!((install_rect.y - blog_rect.y).abs() < 4.0);
        assert!((blog_rect.y - select_rect.y).abs() < 12.0);
        assert!(blog_rect.x > install_rect.right());
        assert!(select_rect.x > blog_rect.right());

        let cta = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Get Started"))
            .unwrap();
        let cta_rect = tree.get(cta.id).unwrap().rect;
        assert!(cta_rect.height < 40.0, "Get Started should stay 1 line: {cta_rect:?}");

        let tagline = graph
            .nodes
            .iter()
            .find(|n| {
                n.label
                    .as_deref()
                    .is_some_and(|s| s.starts_with("A language empowering"))
            })
            .unwrap();
        let tagline_rect = tree.get(tagline.id).unwrap().rect;
        // Clamped to 36px font -> line height ~48.6px, 2-3 lines <= 160px total (not 270px+)
        assert!(
            tagline_rect.height <= 165.0,
            "hero tagline height should be compact: {tagline_rect:?}"
        );
    }

    #[test]
    fn wide_float_fallback_does_not_duplicate_inline_wrappers() {
        let html = r#"
            <html>
              <body>
                <div style="width: 450px;">
                  <div style="float: right; width: 320px; padding: 10px;">
                    <span>First</span> <a href="/a">Second</a>
                  </div>
                  <p>Following paragraph</p>
                </div>
              </body>
            </html>
        "#;

        let mut graph = parse_html_to_semantic(html, "https://example.com").expect("parse");
        let tree = compute_layout(&mut graph, Viewport::new(800.0, 600.0)).expect("layout");

        let float_box_node = graph
            .nodes
            .iter()
            .find(|n| n.visual_style.float_right)
            .expect("float box");
        let first = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("First"))
            .expect("First");
        let second = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Second"))
            .expect("Second");
        let para = graph
            .nodes
            .iter()
            .find(|n| n.label.as_deref() == Some("Following paragraph"))
            .expect("para");

        let float_rect = tree.get(float_box_node.id).unwrap().rect;
        let first_rect = tree.get(first.id).unwrap().rect;
        let second_rect = tree.get(second.id).unwrap().rect;
        let para_rect = tree.get(para.id).unwrap().rect;

        // Float box falls back below 200px threshold (450 - 320 - 16 = 114 < 200) -> stacks above paragraph
        assert!(para_rect.y >= float_rect.bottom() - 1.0);
        // Inline descendants inside the float stay inside float_rect without duplicated wrapper offsets
        assert!((first_rect.y - second_rect.y).abs() < 2.0);
        assert!(first_rect.x >= float_rect.x && first_rect.x <= float_rect.x + 20.0);
        assert!(second_rect.right() <= float_rect.right() + 1.0);
    }
}
