use crate::{DisplayCommand, DisplayList, RenderOptions};
use std::fmt::Write;

/// Renderiza un `DisplayList` a un documento SVG autocontenido con estilos reales,
/// badges Set-of-Marks y leyenda opcional de seguridad.
pub fn render_svg(display_list: &DisplayList, options: &RenderOptions) -> String {
    let w = display_list.viewport.width.max(1.0);
    let h = display_list.viewport.height.max(1.0);
    let mut svg = String::with_capacity(display_list.commands.len() * 140 + 512);

    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 0 {w:.0} {h:.0}">"#
    );
    let _ = writeln!(
        svg,
        r#"  <rect x="0" y="0" width="{w:.0}" height="{h:.0}" fill="{}" stroke="rgb(203,213,225)" stroke-width="1"/>"#,
        display_list.page_background.to_css()
    );

    for cmd in &display_list.commands {
        match cmd {
            DisplayCommand::FillRect {
                node_id,
                rect,
                color,
                radius,
            } => {
                let rx = if *radius > 0.0 {
                    format!(r#" rx="{radius:.1}""#)
                } else {
                    String::new()
                };
                let _ = writeln!(
                    svg,
                    r#"  <rect data-node-id="{}" x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}"{rx} fill="{}"/>"#,
                    node_id.0,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    color.to_css()
                );
            }
            DisplayCommand::StrokeRect {
                node_id,
                rect,
                stroke,
                radius,
            } => {
                let rx = if *radius > 0.0 {
                    format!(r#" rx="{radius:.1}""#)
                } else {
                    String::new()
                };
                let dash = if stroke.dashed {
                    r#" stroke-dasharray="5,4""#
                } else {
                    ""
                };
                let _ = writeln!(
                    svg,
                    r#"  <rect data-node-id="{}" x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}"{rx} fill="none" stroke="{}" stroke-width="{:.1}"{dash}/>"#,
                    node_id.0,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    stroke.color.to_css(),
                    stroke.width
                );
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
                let escaped = escape_xml(text);
                let weight = if *bold { r#" font-weight="bold""# } else { "" };
                let _ = writeln!(
                    svg,
                    r#"  <text data-node-id="{}" x="{:.1}" y="{:.1}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="{:.1}"{weight} fill="{}">{escaped}</text>"#,
                    node_id.0,
                    x,
                    y,
                    font_size,
                    color.to_css()
                );
            }
            DisplayCommand::DrawImage {
                node_id,
                rect,
                src,
                alt,
                radius,
            } => {
                let rx = if *radius > 0.0 {
                    format!(r#" rx="{radius:.1}""#)
                } else {
                    String::new()
                };
                let label = escape_xml(alt.as_deref().unwrap_or("image"));
                let _ = writeln!(
                    svg,
                    r#"  <g data-image-node="{}" data-src="{}"><rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}"{rx} fill="rgb(226,232,240)" stroke="rgb(148,163,184)" stroke-width="1"/><text x="{:.1}" y="{:.1}" font-family="ui-sans-serif, system-ui, sans-serif" font-size="11" fill="rgb(71,85,105)">[IMG: {label}]</text></g>"#,
                    node_id.0,
                    escape_xml(src),
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    rect.x + 6.0,
                    rect.y + 16.0
                );
            }
            DisplayCommand::DrawBadge {
                node_id,
                x,
                y,
                label,
                background,
                foreground,
            } => {
                let escaped = escape_xml(label);
                let badge_w = (label.chars().count() as f32 * 6.8 + 10.0).max(24.0);
                let badge_h = 16.0;
                let _ = writeln!(
                    svg,
                    r#"  <g data-som-badge="{}"><rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="3" fill="{}"/><text x="{:.1}" y="{:.1}" font-family="ui-monospace, monospace" font-size="10.5" font-weight="bold" fill="{}">{escaped}</text></g>"#,
                    node_id.0,
                    x,
                    y,
                    badge_w,
                    badge_h,
                    background.to_css(),
                    x + 5.0,
                    y + 11.5,
                    foreground.to_css()
                );
            }
        }
    }

    if options.show_legend {
        let legend_w = 270.0_f32.min(w - 16.0).max(120.0);
        let legend_x = (w - legend_w - 8.0).max(4.0);
        let legend_y = (h - 32.0).max(4.0);
        let overlay_label = if options.show_security_overlay {
            "overlay=on"
        } else {
            "overlay=off"
        };
        let summary = format!(
            "Allowed: {} | Blocked: {} | {overlay_label}",
            display_list.allowed_count, display_list.blocked_count
        );
        let _ = writeln!(
            svg,
            r#"  <g data-legend="true"><rect x="{legend_x:.1}" y="{legend_y:.1}" width="{legend_w:.1}" height="24" rx="4" fill="rgba(15,23,42,0.88)"/><text x="{:.1}" y="{:.1}" font-family="ui-monospace, monospace" font-size="11" fill="rgb(248,250,252)">{}</text></g>"#,
            legend_x + 8.0,
            legend_y + 15.5,
            escape_xml(&summary)
        );
    }

    svg.push_str("</svg>\n");
    svg
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}
