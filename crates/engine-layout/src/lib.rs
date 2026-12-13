use anyhow::{Result, anyhow};
use semantic_dom::{SemanticGraph, SemanticNode, SemanticNodeId, SemanticRole, VisibilityFlags};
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

    let root_taffy = build_taffy_subtree(
        graph,
        graph.root,
        DEFAULT_FONT_SIZE_PX,
        viewport.width,
        &mut taffy,
        &mut semantic_to_taffy,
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

fn build_taffy_subtree(
    graph: &SemanticGraph,
    semantic_id: SemanticNodeId,
    inherited_font_size: f32,
    available_width: f32,
    taffy: &mut TaffyTree<()>,
    semantic_to_taffy: &mut HashMap<SemanticNodeId, NodeId>,
) -> Result<NodeId> {
    let node = graph
        .get(semantic_id)
        .ok_or_else(|| anyhow!("missing semantic node {semantic_id:?}"))?;

    let font_size = effective_font_size(node, inherited_font_size);
    let child_available_width = node
        .layout_hints
        .width_px
        .map(|w| (w.max(0)) as f32)
        .unwrap_or(available_width);

    let mut taffy_children = Vec::with_capacity(node.children.len());
    for &child_id in &node.children {
        let child_taffy = build_taffy_subtree(
            graph,
            child_id,
            font_size,
            child_available_width,
            taffy,
            semantic_to_taffy,
        )?;
        taffy_children.push(child_taffy);
    }

    let style = style_for_node(node, font_size, available_width);
    let taffy_id = taffy
        .new_with_children(style, &taffy_children)
        .map_err(|err| anyhow!("failed to insert taffy node: {err:?}"))?;
    semantic_to_taffy.insert(semantic_id, taffy_id);

    Ok(taffy_id)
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

fn style_for_node(node: &SemanticNode, font_size: f32, available_width: f32) -> Style {
    if !node.visibility.is_human_readable() {
        return Style {
            display: Display::None,
            ..Style::default()
        };
    }

    let hints = &node.layout_hints;
    let mut style = Style {
        display: Display::Flex,
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        position: if hints.position_absolute {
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
            style.size = Size {
                width: Dimension::Percent(1.0),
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
            }
        }
        SemanticRole::Button => {
            style.size = Size {
                width: Dimension::Length(120.0),
                height: Dimension::Length(32.0),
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

    // Sobrescribir con width/height explícitos si el autor los declaró en CSS
    if let Some(w) = hints.width_px {
        style.size.width = Dimension::Length((w.max(0)) as f32);
    }
    if let Some(h) = hints.height_px {
        style.size.height = Dimension::Length((h.max(0)) as f32);
    }

    style
}

fn estimate_text_size(text: &str, font_size: f32, max_width: f32) -> (f32, f32) {
    let char_w = (font_size * 0.55).max(4.0);
    let line_h = (font_size * 1.35).max(12.0);
    let chars = text.chars().count().max(1) as f32;
    let raw_w = chars * char_w;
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

    let rect = LayoutRect {
        x: parent_x + layout.location.x,
        y: parent_y + layout.location.y,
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
}
