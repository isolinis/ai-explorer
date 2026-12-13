use crate::{DisplayList, RenderNodeStatus};

struct GridRect {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

struct BorderChars {
    corner: char,
    horiz: char,
    vert: char,
}

/// Renderiza una vista previa wireframe ASCII del viewport actual para inspección en terminal.
pub fn render_ascii(display_list: &DisplayList, cols: usize, rows: usize) -> String {
    let cols = cols.max(24);
    let rows = rows.max(8);

    let mut grid = vec![vec![' '; cols]; rows];
    draw_border(
        &mut grid,
        GridRect {
            x0: 0,
            y0: 0,
            x1: cols - 1,
            y1: rows - 1,
        },
        BorderChars {
            corner: '+',
            horiz: '-',
            vert: '|',
        },
    );

    let vw = display_list.viewport.width.max(1.0);
    let vh = display_list.viewport.height.max(1.0);
    let inner_w = (cols - 2) as f32;
    let inner_h = (rows - 2) as f32;

    for meta in &display_list.nodes {
        let r = meta.viewport_rect;
        let x0 = (1.0 + (r.x / vw) * inner_w)
            .floor()
            .clamp(1.0, (cols - 2) as f32) as usize;
        let y0 = (1.0 + (r.y / vh) * inner_h)
            .floor()
            .clamp(1.0, (rows - 2) as f32) as usize;
        let x1 = (1.0 + ((r.right() - 0.5).max(r.x) / vw) * inner_w)
            .floor()
            .clamp(x0 as f32, (cols - 2) as f32) as usize;
        let y1 = (1.0 + ((r.bottom() - 0.5).max(r.y) / vh) * inner_h)
            .floor()
            .clamp(y0 as f32, (rows - 2) as f32) as usize;

        let is_blocked = meta.status != RenderNodeStatus::Allowed;
        let mut drew_border = false;
        if x1 > x0 + 1 && y1 > y0 + 1 {
            if is_blocked {
                draw_border(
                    &mut grid,
                    GridRect { x0, y0, x1, y1 },
                    BorderChars {
                        corner: 'x',
                        horiz: '.',
                        vert: ':',
                    },
                );
                drew_border = true;
            } else if meta.interactive || meta.role_name == "MainContent" || meta.role_name == "Form"
            {
                draw_border(
                    &mut grid,
                    GridRect { x0, y0, x1, y1 },
                    BorderChars {
                        corner: '+',
                        horiz: '-',
                        vert: '|',
                    },
                );
                drew_border = true;
            }
        }

        let label = if is_blocked {
            format!("[!#{}] {}", meta.node_id.0, meta.status.short_tag())
        } else if let Some(text) = &meta.display_text {
            format!("[#{}] {text}", meta.node_id.0)
        } else if meta.interactive {
            format!("[#{}] {}", meta.node_id.0, meta.role_name)
        } else {
            continue;
        };

        let text_x = if drew_border { x0 + 1 } else { x0.max(2) };
        let text_y = if drew_border { y0 + 1 } else { y0 };
        let max_x = if drew_border { x1 - 1 } else { cols - 3 };
        draw_text(&mut grid, text_x, text_y, max_x, &label);
    }

    let header = format!(
        "Viewport {:.0}x{:.0} (scroll {:.0}, {:.0}) | Allowed: {} | Blocked: {}",
        display_list.viewport.width,
        display_list.viewport.height,
        display_list.viewport.scroll_x,
        display_list.viewport.scroll_y,
        display_list.allowed_count,
        display_list.blocked_count,
    );

    let mut lines = Vec::with_capacity(rows + 1);
    lines.push(header);
    for row in grid {
        lines.push(row.into_iter().collect());
    }
    lines.join("\n")
}

fn draw_border(grid: &mut [Vec<char>], rect: GridRect, chars: BorderChars) {
    for x in rect.x0..=rect.x1 {
        grid[rect.y0][x] = chars.horiz;
        grid[rect.y1][x] = chars.horiz;
    }
    for row in grid.iter_mut().take(rect.y1 + 1).skip(rect.y0) {
        row[rect.x0] = chars.vert;
        row[rect.x1] = chars.vert;
    }
    grid[rect.y0][rect.x0] = chars.corner;
    grid[rect.y0][rect.x1] = chars.corner;
    grid[rect.y1][rect.x0] = chars.corner;
    grid[rect.y1][rect.x1] = chars.corner;
}

fn draw_text(grid: &mut [Vec<char>], start_x: usize, y: usize, max_x: usize, text: &str) {
    if y >= grid.len() || start_x > max_x {
        return;
    }
    let row = &mut grid[y];
    for (offset, ch) in text.chars().enumerate() {
        let x = start_x + offset;
        if x > max_x || x >= row.len() {
            break;
        }
        if !ch.is_control() {
            row[x] = ch;
        }
    }
}
