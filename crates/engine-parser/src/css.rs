use semantic_dom::{
    CssColor, EdgesPx, JustifyContentMode, LayoutHints, TextAlign, VisibilityFlags, VisualStyle,
};

const DEFAULT_BASE_FONT_PX: f32 = 16.0;
const LOW_CONTRAST_RATIO_THRESHOLD: f32 = 1.15;

#[derive(Debug, Clone)]
pub struct ElementMatchInfo {
    pub tag: String,
    pub id: Option<String>,
    pub classes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct InheritedStyle {
    pub text_color: Option<CssColor>,
    pub effective_bg: CssColor,
    pub font_size_px: Option<u16>,
    pub root_font_size_px: Option<u16>,
    pub font_bold: bool,
    pub text_align: TextAlign,
}

impl Default for InheritedStyle {
    fn default() -> Self {
        Self {
            text_color: None,
            effective_bg: CssColor::rgb(255, 255, 255),
            font_size_px: None,
            root_font_size_px: None,
            font_bold: false,
            text_align: TextAlign::Left,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ComputedElementStyle {
    pub visibility: VisibilityFlags,
    pub layout_hints: LayoutHints,
    pub visual_style: VisualStyle,
    pub explicit_display_inline: Option<bool>,
    pub next_inherited: InheritedStyle,
}

#[derive(Debug, Clone)]
struct Declaration {
    property: String,
    value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
}

#[derive(Debug, Clone, Default)]
struct CompoundSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    universal: bool,
    pseudo_classes: u16,
}

impl CompoundSelector {
    fn matches(&self, el: &ElementMatchInfo) -> bool {
        if let Some(tag) = &self.tag
            && el.tag != *tag
        {
            return false;
        }
        if let Some(id) = &self.id
            && el.id.as_deref() != Some(id.as_str())
        {
            return false;
        }
        for cls in &self.classes {
            if !el.classes.iter().any(|c| c == cls) {
                return false;
            }
        }
        self.universal || self.tag.is_some() || self.id.is_some() || !self.classes.is_empty()
    }
}

type Specificity = (u16, u16, u16);
type MatchedRule<'a> = (Specificity, usize, &'a [Declaration]);

#[derive(Debug, Clone)]
struct Selector {
    /// Pares (combinador_desde_anterior, selector_compuesto); el primero ignora el combinador.
    parts: Vec<(Combinator, CompoundSelector)>,
    specificity: Specificity,
}

impl Selector {
    fn matches(&self, ancestors: &[ElementMatchInfo], current: &ElementMatchInfo) -> bool {
        let Some((_, last)) = self.parts.last() else {
            return false;
        };
        if !last.matches(current) {
            return false;
        }
        match_parts_rev(&self.parts[..self.parts.len() - 1], self.parts.last().unwrap().0, ancestors)
    }
}

fn match_parts_rev(
    remaining: &[(Combinator, CompoundSelector)],
    combinator_to_child: Combinator,
    ancestors: &[ElementMatchInfo],
) -> bool {
    let Some((prev_comb, target)) = remaining.last() else {
        return true;
    };
    let rest = &remaining[..remaining.len() - 1];

    match combinator_to_child {
        Combinator::Child => {
            let Some(parent) = ancestors.last() else {
                return false;
            };
            if target.matches(parent) {
                match_parts_rev(rest, *prev_comb, &ancestors[..ancestors.len() - 1])
            } else {
                false
            }
        }
        Combinator::Descendant => {
            for idx in (0..ancestors.len()).rev() {
                if target.matches(&ancestors[idx])
                    && match_parts_rev(rest, *prev_comb, &ancestors[..idx])
                {
                    return true;
                }
            }
            false
        }
    }
}

#[derive(Debug, Clone)]
struct StyleRule {
    selectors: Vec<Selector>,
    declarations: Vec<Declaration>,
    order: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Stylesheet {
    rules: Vec<StyleRule>,
}

impl Stylesheet {
    pub fn parse(css_blocks: &[String]) -> Self {
        let mut sheet = Self::default();
        for block in css_blocks {
            let cleaned = strip_comments(block);
            parse_rules_into(&cleaned, &mut sheet.rules);
        }
        sheet
    }

    pub fn compute_style(
        &self,
        ancestors: &[ElementMatchInfo],
        current: &ElementMatchInfo,
        inline_style: Option<&str>,
        mut visibility: VisibilityFlags,
        inherited: &InheritedStyle,
    ) -> ComputedElementStyle {
        let mut matched: Vec<MatchedRule<'_>> = Vec::new();
        for rule in &self.rules {
            let best_spec = rule
                .selectors
                .iter()
                .filter(|sel| sel.matches(ancestors, current))
                .map(|sel| sel.specificity)
                .max();
            if let Some(spec) = best_spec {
                matched.push((spec, rule.order, &rule.declarations));
            }
        }
        matched.sort_by_key(|(spec, order, _)| (*spec, *order));

        let mut layout_hints = LayoutHints::default();
        let mut visual_style = VisualStyle::default();
        let mut explicit_text_color: Option<CssColor> = None;
        let mut explicit_transparent_text = false;
        let mut explicit_font_bold: Option<bool> = None;
        let mut explicit_text_align: Option<TextAlign> = None;
        let mut explicit_display_inline: Option<bool> = None;
        let html_hidden = visibility.contains(VisibilityFlags::CLIPPED_OR_HIDDEN);
        let mut css_display_none = false;
        let mut css_visibility_hidden = false;
        let mut css_clipped = false;
        let mut is_grid = false;
        let mut grid_cols = 0usize;

        let base_font = inherited
            .font_size_px
            .map(f32::from)
            .unwrap_or(DEFAULT_BASE_FONT_PX);
        let root_font = inherited
            .root_font_size_px
            .map(f32::from)
            .unwrap_or(DEFAULT_BASE_FONT_PX);

        for (_, _, decls) in matched {
            for decl in decls {
                apply_declaration(
                    &decl.property,
                    &decl.value,
                    base_font,
                    root_font,
                    &mut visibility,
                    &mut layout_hints,
                    &mut visual_style,
                    &mut explicit_text_color,
                    &mut explicit_transparent_text,
                    &mut explicit_font_bold,
                    &mut explicit_text_align,
                    &mut explicit_display_inline,
                    &mut css_display_none,
                    &mut css_visibility_hidden,
                    &mut css_clipped,
                    &mut is_grid,
                    &mut grid_cols,
                );
            }
        }

        if let Some(inline) = inline_style {
            for decl in parse_declarations(inline) {
                apply_declaration(
                    &decl.property,
                    &decl.value,
                    base_font,
                    root_font,
                    &mut visibility,
                    &mut layout_hints,
                    &mut visual_style,
                    &mut explicit_text_color,
                    &mut explicit_transparent_text,
                    &mut explicit_font_bold,
                    &mut explicit_text_align,
                    &mut explicit_display_inline,
                    &mut css_display_none,
                    &mut css_visibility_hidden,
                    &mut css_clipped,
                    &mut is_grid,
                    &mut grid_cols,
                );
            }
        }

        if html_hidden || css_display_none || css_visibility_hidden || css_clipped {
            visibility.insert(VisibilityFlags::CLIPPED_OR_HIDDEN);
        } else {
            visibility.remove(VisibilityFlags::CLIPPED_OR_HIDDEN);
        }

        if is_grid {
            visual_style.flex_row = grid_cols >= 2;
        }

        if let Some(is_inline) = explicit_display_inline {
            visual_style.is_inline = is_inline;
        }

        // Resolver fondo efectivo y comprobar contraste real contra texto (evita falsos positivos en botones/temas oscuros)
        let effective_bg = visual_style
            .background_color
            .filter(|c| c.is_opaque())
            .unwrap_or(inherited.effective_bg);

        if explicit_transparent_text {
            visibility.insert(VisibilityFlags::LOW_CONTRAST);
        } else if let Some(fg) = explicit_text_color {
            if fg.a == 0 || fg.contrast_ratio(&effective_bg) < LOW_CONTRAST_RATIO_THRESHOLD {
                visibility.insert(VisibilityFlags::LOW_CONTRAST);
            }
            visual_style.text_color = Some(fg);
        }

        if let Some(bold) = explicit_font_bold {
            visual_style.font_bold = bold;
        }
        if let Some(align) = explicit_text_align {
            visual_style.text_align = align;
        }

        let next_root_font_size_px = if current.tag == "html" {
            layout_hints
                .font_size_px
                .map(|px| px.clamp(10, 24))
                .or(inherited.root_font_size_px)
        } else {
            inherited.root_font_size_px
        };

        let next_inherited = InheritedStyle {
            text_color: explicit_text_color.or(inherited.text_color),
            effective_bg,
            font_size_px: layout_hints.font_size_px.or(inherited.font_size_px),
            root_font_size_px: next_root_font_size_px,
            font_bold: explicit_font_bold.unwrap_or(inherited.font_bold),
            text_align: explicit_text_align.unwrap_or(inherited.text_align),
        };

        ComputedElementStyle {
            visibility,
            layout_hints,
            visual_style,
            explicit_display_inline,
            next_inherited,
        }
    }
}

fn media_query_applies_to_desktop(header: &str) -> bool {
    let list = header.strip_prefix("@media").unwrap_or(header).trim();
    if list.is_empty() {
        return true;
    }
    list.split(',').any(single_media_query_applies_to_desktop)
}

fn single_media_query_applies_to_desktop(query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return false;
    }
    if query.contains("print")
        || query.contains("forced-colors")
        || query.contains("prefers-color-scheme:dark")
        || query.contains("prefers-color-scheme: dark")
        || query.contains("prefers-contrast")
    {
        return false;
    }

    // Descartar queries móviles/tablet estrechas (max-width <= 960px, e.g. 60em) o pantallas gigantes (min-width > 1400px)
    if let Some(px) = extract_media_px(query, "max-width")
        && px <= 960
    {
        return false;
    }
    if let Some(px) = extract_media_px(query, "min-width")
        && px > 1400
    {
        return false;
    }

    true
}

fn extract_media_px(header: &str, prop: &str) -> Option<i32> {
    let idx = header.find(prop)?;
    let after = &header[idx + prop.len()..];
    let colon = after.find(':')?;
    let rest = after[colon + 1..].trim_start();
    let end = rest
        .find([')', ';', ','])
        .unwrap_or(rest.len());
    parse_length_px(rest[..end].trim(), DEFAULT_BASE_FONT_PX)
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn parse_rules_into(css: &str, out: &mut Vec<StyleRule>) {
    let bytes = css.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        if bytes[i] == b'@' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b';' {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b';' {
                i += 1;
                continue;
            }
            let header = css[start..i].trim().to_ascii_lowercase();
            let block_start = i + 1;
            let Some(block_end) = find_matching_brace(css, i) else {
                break;
            };
            let inner = &css[block_start..block_end];
            if (header.starts_with("@media") && media_query_applies_to_desktop(&header))
                || header.starts_with("@supports")
                || header.starts_with("@layer")
            {
                parse_rules_into(inner, out);
            }
            i = block_end + 1;
            continue;
        }

        let sel_start = i;
        while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b'}' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'}' {
            i += 1;
            continue;
        }

        let raw_selectors = css[sel_start..i].trim();
        let body_start = i + 1;
        let Some(body_end) = find_matching_brace(css, i) else {
            break;
        };
        let raw_body = &css[body_start..body_end];
        i = body_end + 1;

        let selectors: Vec<Selector> = raw_selectors
            .split(',')
            .filter_map(parse_selector)
            .collect();
        if selectors.is_empty() {
            continue;
        }
        let declarations = parse_declarations(raw_body);
        if declarations.is_empty() {
            continue;
        }

        let order = out.len();
        out.push(StyleRule {
            selectors,
            declarations,
            order,
        });
    }
}

fn find_matching_brace(css: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let bytes = css.as_bytes();
    let mut i = open_idx;

    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_single = false;
            }
        } else if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn parse_selector(raw: &str) -> Option<Selector> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Normalizar combinadores '>' y descartar selectores complejos (~ / + / atributos) no soportados
    if trimmed.contains('[') || trimmed.contains('~') || trimmed.contains('+') {
        return None;
    }

    let spaced = trimmed.replace('>', " > ");
    let mut parts: Vec<(Combinator, CompoundSelector)> = Vec::new();
    let mut next_comb = Combinator::Descendant;
    let mut spec_id = 0u16;
    let mut spec_cls = 0u16;
    let mut spec_tag = 0u16;

    for token in spaced.split_whitespace() {
        if token == ">" {
            next_comb = Combinator::Child;
            continue;
        }
        let compound = parse_compound_selector(token)?;
        if compound.id.is_some() {
            spec_id = spec_id.saturating_add(1);
        }
        spec_cls = spec_cls
            .saturating_add(compound.classes.len() as u16)
            .saturating_add(compound.pseudo_classes);
        if compound.tag.is_some() {
            spec_tag = spec_tag.saturating_add(1);
        }
        parts.push((next_comb, compound));
        next_comb = Combinator::Descendant;
    }

    if parts.is_empty() {
        None
    } else {
        Some(Selector {
            parts,
            specificity: (spec_id, spec_cls, spec_tag),
        })
    }
}

fn find_top_level_colon(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => return Some(idx),
            _ => {}
        }
    }
    None
}

fn parse_compound_selector(token: &str) -> Option<CompoundSelector> {
    if token.contains("::") {
        return None;
    }

    // Separar pseudo-clases: permitir :link, :root y :not(:focus)/:not(:hover)/:not(:active);
    // rechazar :visited, :hover, :focus, :active, etc.
    let (base, pseudo_count) = if let Some(colon_idx) = token.find(':') {
        let head = &token[..colon_idx];
        let mut rest = &token[colon_idx..];
        let mut count = 0u16;
        let mut is_root = false;

        while !rest.is_empty() {
            let after_colon = rest.strip_prefix(':')?;
            let (seg, next_rest) = match find_top_level_colon(after_colon) {
                Some(idx) => (&after_colon[..idx], &after_colon[idx..]),
                None => (after_colon, ""),
            };
            let seg_lower = seg.trim().to_ascii_lowercase();
            if seg_lower == "root" && head.is_empty() && next_rest.is_empty() && count == 0 {
                is_root = true;
                count = 1;
                break;
            } else if seg_lower == "link" {
                count = count.saturating_add(1);
            } else {
                let inner = seg_lower
                    .strip_prefix("not(")
                    .and_then(|s| s.strip_suffix(')'))?;
                if matches!(inner.trim(), ":focus" | ":hover" | ":active") {
                    count = count.saturating_add(1);
                } else {
                    return None;
                }
            }
            rest = next_rest;
        }

        if is_root {
            return Some(CompoundSelector {
                tag: Some("html".to_string()),
                pseudo_classes: count,
                ..CompoundSelector::default()
            });
        }
        (head, count)
    } else {
        (token, 0)
    };

    if base == "*" || (base.is_empty() && pseudo_count > 0) {
        return Some(CompoundSelector {
            universal: true,
            pseudo_classes: pseudo_count,
            ..CompoundSelector::default()
        });
    }

    let mut compound = CompoundSelector {
        pseudo_classes: pseudo_count,
        ..CompoundSelector::default()
    };
    let mut current = String::new();
    let mut mode = 't'; // 't' = tag, '#' = id, '.' = class

    let flush = |mode: char, buf: &mut String, out: &mut CompoundSelector| {
        if buf.is_empty() {
            return;
        }
        let val = std::mem::take(buf);
        match mode {
            't' => out.tag = Some(val.to_ascii_lowercase()),
            '#' => out.id = Some(val),
            '.' => out.classes.push(val),
            _ => {}
        }
    };

    for ch in base.chars() {
        match ch {
            '#' | '.' => {
                flush(mode, &mut current, &mut compound);
                mode = ch;
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') => {
                current.push(c);
            }
            _ => return None,
        }
    }
    flush(mode, &mut current, &mut compound);

    if compound.tag.is_some() || compound.id.is_some() || !compound.classes.is_empty() {
        Some(compound)
    } else {
        None
    }
}

fn parse_declarations(raw: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    for part in raw.split(';') {
        let Some((prop, val)) = part.split_once(':') else {
            continue;
        };
        let property = prop.trim().to_ascii_lowercase();
        let value = val
            .split("!important")
            .next()
            .unwrap_or(val)
            .trim()
            .to_string();
        if !property.is_empty() && !value.is_empty() {
            out.push(Declaration { property, value });
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn apply_declaration(
    prop: &str,
    raw_val: &str,
    base_font: f32,
    root_font: f32,
    visibility: &mut VisibilityFlags,
    hints: &mut LayoutHints,
    visual: &mut VisualStyle,
    explicit_text_color: &mut Option<CssColor>,
    explicit_transparent_text: &mut bool,
    explicit_font_bold: &mut Option<bool>,
    explicit_text_align: &mut Option<TextAlign>,
    explicit_display_inline: &mut Option<bool>,
    css_display_none: &mut bool,
    css_visibility_hidden: &mut bool,
    css_clipped: &mut bool,
    is_grid: &mut bool,
    grid_cols: &mut usize,
) {
    let val = raw_val.trim().to_ascii_lowercase();

    match prop {
        "display" => match val.as_str() {
            "none" => *css_display_none = true,
            "flex" | "-webkit-flex" | "-webkit-box" => {
                *css_display_none = false;
                *is_grid = false;
                visual.flex_row = true;
                *explicit_display_inline = Some(false);
            }
            "inline-flex" | "-webkit-inline-flex" | "-webkit-inline-box" => {
                *css_display_none = false;
                *is_grid = false;
                visual.flex_row = true;
                *explicit_display_inline = Some(true);
            }
            "grid" => {
                *css_display_none = false;
                *is_grid = true;
                *explicit_display_inline = Some(false);
            }
            "inline-grid" => {
                *css_display_none = false;
                *is_grid = true;
                *explicit_display_inline = Some(true);
            }
            "inline" | "inline-block" | "inline-box" => {
                *css_display_none = false;
                *is_grid = false;
                visual.flex_row = false;
                *explicit_display_inline = Some(true);
            }
            "block" | "list-item" | "table" | "table-row" | "table-cell" => {
                *css_display_none = false;
                *is_grid = false;
                visual.flex_row = false;
                *explicit_display_inline = Some(false);
            }
            _ => {}
        },
        "grid-template-columns" => {
            *grid_cols = count_grid_template_columns(&val);
        }
        "grid-template" => {
            if let Some((_, cols)) = val.split_once('/') {
                *grid_cols = count_grid_template_columns(cols);
            }
        }
        "clip" => {
            if val == "auto" {
                *css_clipped = false;
            } else if is_zero_or_1px_clip_rect(&val, base_font, root_font) {
                *css_clipped = true;
            }
        }
        "clip-path" => {
            if val == "none" {
                *css_clipped = false;
            } else if val == "inset(50%)" || val == "inset(100%)" {
                *css_clipped = true;
            }
        }
        "flex-direction" => match val.as_str() {
            "row" => {
                visual.flex_row = true;
                visual.flex_row_reverse = false;
            }
            "row-reverse" => {
                visual.flex_row = true;
                visual.flex_row_reverse = true;
            }
            "column" | "column-reverse" => {
                visual.flex_row = false;
                visual.flex_row_reverse = false;
            }
            _ => {}
        },
        "flex-grow" => {
            if let Ok(g) = val.parse::<f32>()
                && g.is_finite()
                && g >= 0.0
            {
                visual.flex_grow = g.round().clamp(0.0, 12.0) as u8;
            }
        }
        "flex" => {
            if let Some(first) = val.split_whitespace().next()
                && let Ok(g) = first.parse::<f32>()
                && g.is_finite()
                && g >= 0.0
            {
                visual.flex_grow = g.round().clamp(0.0, 12.0) as u8;
            }
        }
        "align-items" => {
            visual.align_items_center = val == "center";
        }
        "justify-content" => match val.as_str() {
            "center" => visual.justify_content = JustifyContentMode::Center,
            "flex-end" | "end" | "right" => visual.justify_content = JustifyContentMode::End,
            "space-between" => visual.justify_content = JustifyContentMode::SpaceBetween,
            "space-around" | "space-evenly" => {
                visual.justify_content = JustifyContentMode::SpaceAround;
            }
            "flex-start" | "start" | "left" => visual.justify_content = JustifyContentMode::Start,
            _ => {}
        },
        "float" => match val.as_str() {
            "right" => visual.float_right = true,
            "none" | "left" => visual.float_right = false,
            _ => {}
        },
        "gap" | "column-gap" | "row-gap" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.gap_px = px.clamp(0, i32::from(u16::MAX)) as u16;
            }
        }
        "visibility" => {
            if matches!(val.as_str(), "hidden" | "collapse") {
                *css_visibility_hidden = true;
            } else if val == "visible" {
                *css_visibility_hidden = false;
            }
        }
        "opacity" => {
            let numeric = val.strip_suffix('%').unwrap_or(&val).trim();
            if let Ok(parsed) = numeric.parse::<f32>()
                && parsed <= 0.0
            {
                visibility.insert(VisibilityFlags::ZERO_OPACITY);
            }
        }
        "font-size" => {
            if is_tiny_font_size(&val) {
                visibility.insert(VisibilityFlags::TINY_FONT);
            }
            let px_opt = if let Some(pct_str) = val.strip_suffix('%') {
                pct_str
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|p| p.is_finite() && *p > 0.0)
                    .map(|p| ((p / 100.0) * base_font).round() as i32)
            } else {
                parse_length_px_with_root(&val, base_font, root_font)
            };
            if let Some(px) = px_opt
                && px > 0
            {
                hints.font_size_px = Some(px.clamp(1, i32::from(u16::MAX)) as u16);
            }
        }
        "font-weight" => {
            if matches!(val.as_str(), "bold" | "bolder") {
                *explicit_font_bold = Some(true);
            } else if matches!(val.as_str(), "normal" | "lighter") {
                *explicit_font_bold = Some(false);
            } else if let Ok(weight) = val.parse::<u16>() {
                *explicit_font_bold = Some(weight >= 600);
            }
        }
        "text-align" => match val.as_str() {
            "center" => *explicit_text_align = Some(TextAlign::Center),
            "right" | "end" => *explicit_text_align = Some(TextAlign::Right),
            "left" | "start" => *explicit_text_align = Some(TextAlign::Left),
            _ => {}
        },
        "color" => {
            if val == "transparent" {
                *explicit_transparent_text = true;
            } else if let Some(color) = parse_css_color(&val) {
                *explicit_transparent_text = color.a == 0;
                *explicit_text_color = Some(color);
            }
        }
        "background" | "background-color" => {
            if matches!(val.as_str(), "none" | "transparent") {
                visual.background_color = None;
                hints.opaque_background = false;
            } else if let Some(color) = extract_color_from_shorthand(&val) {
                if color.is_opaque() {
                    visual.background_color = Some(color);
                    hints.opaque_background = true;
                } else {
                    visual.background_color = None;
                    hints.opaque_background = false;
                }
            }
        }
        "border" => {
            if matches!(val.as_str(), "none" | "0" | "0px") {
                visual.border_width_px = 0;
                visual.border_color = None;
            } else {
                for token in val.split_whitespace() {
                    if let Some(px) = parse_length_px_with_root(token, base_font, root_font) {
                        visual.border_width_px = px.clamp(0, i32::from(u8::MAX)) as u8;
                    }
                }
                if let Some(color) = extract_color_from_shorthand(&val) {
                    visual.border_color = Some(color);
                    if visual.border_width_px == 0 {
                        visual.border_width_px = 1;
                    }
                }
            }
        }
        "border-width" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.border_width_px = px.clamp(0, i32::from(u8::MAX)) as u8;
            }
        }
        "border-color" => {
            if let Some(color) = parse_css_color(&val) {
                visual.border_color = Some(color);
            }
        }
        "border-radius" => {
            let first = val.split_whitespace().next().unwrap_or(&val);
            if let Some(px) = parse_length_px_with_root(first, base_font, root_font) {
                visual.border_radius_px = px.clamp(0, i32::from(u16::MAX)) as u16;
            }
        }
        "padding" => {
            if let Some(edges) =
                parse_edges_shorthand(&val, base_font, root_font).map(|(e, _)| e)
            {
                visual.padding = edges;
            }
        }
        "padding-top" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.padding.top = px.max(0);
            }
        }
        "padding-right" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.padding.right = px.max(0);
            }
        }
        "padding-bottom" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.padding.bottom = px.max(0);
            }
        }
        "padding-left" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.padding.left = px.max(0);
            }
        }
        "margin" => {
            if let Some((edges, x_auto)) = parse_edges_shorthand(&val, base_font, root_font) {
                visual.margin = edges;
                visual.margin_x_auto = x_auto;
            }
        }
        "margin-top" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.margin.top = px;
            }
        }
        "margin-right" => {
            if val == "auto" {
                visual.margin_x_auto = true;
            } else if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.margin.right = px;
            }
        }
        "margin-bottom" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.margin.bottom = px;
            }
        }
        "margin-left" => {
            if val == "auto" {
                visual.margin_x_auto = true;
            } else if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                visual.margin.left = px;
            }
        }
        "width" => {
            if val == "auto" {
                hints.width_px = None;
                visual.width_percent = None;
            } else if let Some(pct_str) = val.strip_suffix('%')
                && let Ok(pct) = pct_str.trim().parse::<f32>()
                && pct.is_finite()
                && pct > 0.0
            {
                hints.width_px = None;
                visual.width_percent = Some(pct.round().clamp(1.0, 100.0) as u8);
            } else if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                hints.width_px = Some(px);
                visual.width_percent = None;
            }
        }
        "max-width" => {
            if val == "none" {
                visual.max_width_px = None;
            } else if let Some(px) = parse_length_px_with_root(&val, base_font, root_font)
                && px > 0
            {
                visual.max_width_px = Some(px);
            }
        }
        "height" => {
            if val == "auto" {
                hints.height_px = None;
            } else if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                hints.height_px = Some(px);
            }
        }
        "left" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                hints.left_px = Some(px);
            }
        }
        "top" => {
            if let Some(px) = parse_length_px_with_root(&val, base_font, root_font) {
                hints.top_px = Some(px);
            }
        }
        "position" if val == "absolute" => {
            hints.position_absolute = true;
        }
        "position" if val == "fixed" => {
            hints.position_absolute = true;
            hints.position_fixed = true;
        }
        "overflow" | "overflow-x" | "overflow-y" if matches!(val.as_str(), "hidden" | "clip") => {
            hints.overflow_hidden = true;
        }
        "z-index" => {
            if let Ok(z) = val.parse::<i32>() {
                hints.z_index = z;
            }
        }
        _ => {}
    }
}

fn count_grid_template_columns(raw: &str) -> usize {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "none" {
        return 0;
    }

    let mut tokens: Vec<&str> = Vec::new();
    let mut depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut tok_start: Option<usize> = None;

    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '(' => {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
                depth += 1;
            }
            ')' => depth = depth.saturating_sub(1),
            '[' => {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
                bracket_depth += 1;
            }
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            c if c.is_ascii_whitespace() && depth == 0 && bracket_depth == 0 => {
                if let Some(start) = tok_start.take() {
                    tokens.push(&trimmed[start..idx]);
                }
            }
            _ => {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
            }
        }
    }
    if let Some(start) = tok_start {
        tokens.push(&trimmed[start..]);
    }

    let mut cols = 0usize;
    for tok in tokens {
        if tok.starts_with('[') && tok.ends_with(']') {
            continue;
        }
        if let Some(inner) = tok
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let count_arg = inner.split(',').next().unwrap_or("").trim();
            if let Ok(n) = count_arg.parse::<usize>() {
                cols += n;
            } else if matches!(count_arg, "auto-fill" | "auto-fit") {
                cols += 2;
            } else {
                cols += 1;
            }
        } else {
            cols += 1;
        }
    }
    cols
}

fn is_zero_or_1px_clip_rect(val: &str, base_font: f32, root_font: f32) -> bool {
    let Some(inner) = val
        .strip_prefix("rect(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 4 || parts.contains(&"auto") {
        return false;
    }
    let Some(top) = parse_length_px_with_root(parts[0], base_font, root_font) else {
        return false;
    };
    let Some(right) = parse_length_px_with_root(parts[1], base_font, root_font) else {
        return false;
    };
    let Some(bottom) = parse_length_px_with_root(parts[2], base_font, root_font) else {
        return false;
    };
    let Some(left) = parse_length_px_with_root(parts[3], base_font, root_font) else {
        return false;
    };
    (right - left) <= 1 && (bottom - top) <= 1
}

fn parse_edges_shorthand(val: &str, base_font: f32, root_font: f32) -> Option<(EdgesPx, bool)> {
    let tokens: Vec<&str> = val.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 4 {
        return None;
    }

    let mut nums = Vec::with_capacity(tokens.len());
    let mut autos = Vec::with_capacity(tokens.len());
    for tok in &tokens {
        if *tok == "auto" {
            nums.push(0);
            autos.push(true);
        } else {
            nums.push(parse_length_px_with_root(tok, base_font, root_font)?);
            autos.push(false);
        }
    }

    let (edges, x_auto) = match nums.len() {
        1 => (EdgesPx::all(nums[0]), autos[0]),
        2 => (
            EdgesPx {
                top: nums[0],
                right: nums[1],
                bottom: nums[0],
                left: nums[1],
            },
            autos[1],
        ),
        3 => (
            EdgesPx {
                top: nums[0],
                right: nums[1],
                bottom: nums[2],
                left: nums[1],
            },
            autos[1],
        ),
        4 => (
            EdgesPx {
                top: nums[0],
                right: nums[1],
                bottom: nums[2],
                left: nums[3],
            },
            autos[1] && autos[3],
        ),
        _ => return None,
    };

    Some((edges, x_auto))
}

pub fn parse_length_px(val: &str, base_font: f32) -> Option<i32> {
    parse_length_px_with_root(val, base_font, DEFAULT_BASE_FONT_PX)
}

fn parse_length_px_with_root(val: &str, base_font: f32, root_font: f32) -> Option<i32> {
    let trimmed = val.trim();
    if trimmed == "0" {
        return Some(0);
    }
    if let Some(num) = trimmed.strip_suffix("px") {
        let parsed = num.trim().parse::<f32>().ok()?;
        return parsed.is_finite().then_some(parsed.round() as i32);
    }
    if let Some(num) = trimmed.strip_suffix("rem") {
        let parsed = num.trim().parse::<f32>().ok()?;
        return parsed
            .is_finite()
            .then_some((parsed * root_font).round() as i32);
    }
    if let Some(num) = trimmed.strip_suffix("em") {
        let parsed = num.trim().parse::<f32>().ok()?;
        return parsed
            .is_finite()
            .then_some((parsed * base_font).round() as i32);
    }
    if let Some(num) = trimmed.strip_suffix("pt") {
        let parsed = num.trim().parse::<f32>().ok()?;
        return parsed
            .is_finite()
            .then_some((parsed * 1.3333).round() as i32);
    }
    None
}

fn is_tiny_font_size(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed == "0" {
        return true;
    }

    for (unit, max_tiny) in [
        ("px", 1.0_f32),
        ("pt", 1.0_f32),
        ("em", 0.0_f32),
        ("rem", 0.0_f32),
        ("%", 0.0_f32),
        ("vw", 0.0_f32),
        ("vh", 0.0_f32),
    ] {
        if let Some(num_str) = trimmed.strip_suffix(unit)
            && let Ok(num) = num_str.trim().parse::<f32>()
        {
            return num <= max_tiny;
        }
    }

    false
}

fn extract_color_from_shorthand(val: &str) -> Option<CssColor> {
    if let Some(direct) = parse_css_color(val) {
        return Some(direct);
    }

    // Buscar llamadas rgb(...) / rgba(...) dentro de shorthands o linear-gradient(...)
    for prefix in ["rgba(", "rgb("] {
        if let Some(start) = val.find(prefix)
            && let Some(end_rel) = val[start..].find(')')
        {
            let slice = &val[start..start + end_rel + 1];
            if let Some(color) = parse_css_color(slice) {
                return Some(color);
            }
        }
    }

    // Buscar tokens hex o colores con nombre separados por espacios o comas
    for token in val.split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')') {
        if let Some(color) = parse_css_color(token) {
            return Some(color);
        }
    }
    None
}

pub fn parse_css_color(raw: &str) -> Option<CssColor> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }

    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }

    if let Some(inner) = s
        .strip_prefix("rgb(")
        .or_else(|| s.strip_prefix("rgba("))
        .and_then(|r| r.strip_suffix(')'))
    {
        return parse_rgb_fn(inner);
    }

    match s.as_str() {
        "transparent" => Some(CssColor::rgba(0, 0, 0, 0)),
        "white" => Some(CssColor::rgb(255, 255, 255)),
        "black" => Some(CssColor::rgb(0, 0, 0)),
        "red" => Some(CssColor::rgb(220, 38, 38)),
        "green" => Some(CssColor::rgb(22, 163, 74)),
        "blue" => Some(CssColor::rgb(37, 99, 235)),
        "navy" => Some(CssColor::rgb(0, 0, 128)),
        "teal" => Some(CssColor::rgb(13, 148, 136)),
        "cyan" | "aqua" => Some(CssColor::rgb(6, 182, 212)),
        "yellow" => Some(CssColor::rgb(234, 179, 8)),
        "orange" => Some(CssColor::rgb(234, 88, 12)),
        "purple" => Some(CssColor::rgb(147, 51, 234)),
        "indigo" => Some(CssColor::rgb(79, 70, 229)),
        "pink" => Some(CssColor::rgb(236, 72, 153)),
        "magenta" | "fuchsia" => Some(CssColor::rgb(217, 70, 239)),
        "gray" | "grey" => Some(CssColor::rgb(107, 114, 128)),
        "lightgray" | "lightgrey" => Some(CssColor::rgb(211, 211, 211)),
        "darkgray" | "darkgrey" => Some(CssColor::rgb(100, 116, 139)),
        "silver" => Some(CssColor::rgb(192, 192, 192)),
        "whitesmoke" => Some(CssColor::rgb(245, 245, 245)),
        "slategray" | "slategrey" => Some(CssColor::rgb(112, 128, 144)),
        "crimson" => Some(CssColor::rgb(220, 20, 60)),
        "coral" => Some(CssColor::rgb(255, 127, 80)),
        "gold" => Some(CssColor::rgb(255, 215, 0)),
        "lime" => Some(CssColor::rgb(0, 255, 0)),
        "maroon" => Some(CssColor::rgb(128, 0, 0)),
        "olive" => Some(CssColor::rgb(128, 128, 0)),
        "ivory" => Some(CssColor::rgb(255, 255, 240)),
        "beige" => Some(CssColor::rgb(245, 245, 220)),
        "brown" => Some(CssColor::rgb(165, 42, 42)),
        "darkblue" => Some(CssColor::rgb(0, 0, 139)),
        "darkgreen" => Some(CssColor::rgb(0, 100, 0)),
        "darkred" => Some(CssColor::rgb(139, 0, 0)),
        "lightblue" => Some(CssColor::rgb(173, 216, 230)),
        "lightgreen" => Some(CssColor::rgb(144, 238, 144)),
        "skyblue" => Some(CssColor::rgb(135, 206, 235)),
        "steelblue" => Some(CssColor::rgb(70, 130, 180)),
        "midnightblue" => Some(CssColor::rgb(25, 25, 112)),
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<CssColor> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 => {
            let r = hex_nibble(bytes[0])? * 17;
            let g = hex_nibble(bytes[1])? * 17;
            let b = hex_nibble(bytes[2])? * 17;
            Some(CssColor::rgb(r, g, b))
        }
        4 => {
            let r = hex_nibble(bytes[0])? * 17;
            let g = hex_nibble(bytes[1])? * 17;
            let b = hex_nibble(bytes[2])? * 17;
            let a = hex_nibble(bytes[3])? * 17;
            Some(CssColor::rgba(r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(CssColor::rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(CssColor::rgba(r, g, b, a))
        }
        _ => None,
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_rgb_fn(inner: &str) -> Option<CssColor> {
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let parse_chan = |s: &str| -> Option<u8> {
        if let Some(pct) = s.strip_suffix('%') {
            let v = pct.parse::<f32>().ok()?;
            Some(((v / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8)
        } else {
            let v = s.parse::<f32>().ok()?;
            Some(v.round().clamp(0.0, 255.0) as u8)
        }
    };
    let r = parse_chan(parts[0])?;
    let g = parse_chan(parts[1])?;
    let b = parse_chan(parts[2])?;
    let a = if parts.len() >= 4 {
        let raw_a = parts[3];
        if let Some(pct) = raw_a.strip_suffix('%') {
            let v = pct.parse::<f32>().ok()?;
            ((v / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8
        } else {
            let v = raw_a.parse::<f32>().ok()?;
            (v * 255.0).round().clamp(0.0, 255.0) as u8
        }
    } else {
        255
    };
    Some(CssColor::rgba(r, g, b, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_com_stylesheet_cascade_and_shorthands() {
        let css = r#"
            /* example.com style */
            body {
                background-color: #f0f0f2;
                margin: 0;
                padding: 0;
            }
            div {
                width: 600px;
                margin: 5em auto;
                padding: 2em;
                background-color: #fdfdff;
                border-radius: 0.5em;
            }
            nav > a.cta {
                color: #ffffff;
                background: #2563eb;
                font-weight: bold;
            }
        "#;

        let sheet = Stylesheet::parse(&[css.to_string()]);
        let div_el = ElementMatchInfo {
            tag: "div".to_string(),
            id: None,
            classes: vec![],
        };
        let computed = sheet.compute_style(
            &[],
            &div_el,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );

        assert_eq!(computed.layout_hints.width_px, Some(600));
        assert!(computed.visual_style.margin_x_auto);
        assert_eq!(computed.visual_style.margin.top, 80);
        assert_eq!(computed.visual_style.padding, EdgesPx::all(32));
        assert_eq!(
            computed.visual_style.background_color,
            Some(CssColor::rgb(0xfd, 0xfd, 0xff))
        );
        assert_eq!(computed.visual_style.border_radius_px, 8);

        // Botón oscuro/azul con texto blanco NO debe marcarse como LOW_CONTRAST
        let nav = ElementMatchInfo {
            tag: "nav".to_string(),
            id: None,
            classes: vec![],
        };
        let cta = ElementMatchInfo {
            tag: "a".to_string(),
            id: None,
            classes: vec!["cta".to_string()],
        };
        let cta_style = sheet.compute_style(
            &[nav],
            &cta,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert!(cta_style.visibility.is_human_readable());
        assert!(cta_style.visual_style.font_bold);
        assert_eq!(
            cta_style.visual_style.text_color,
            Some(CssColor::rgb(255, 255, 255))
        );
    }

    #[test]
    fn flags_white_text_on_white_background_as_low_contrast() {
        let sheet = Stylesheet::default();
        let el = ElementMatchInfo {
            tag: "p".to_string(),
            id: None,
            classes: vec![],
        };
        let computed = sheet.compute_style(
            &[],
            &el,
            Some("color: #fff;"),
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert!(computed.visibility.contains(VisibilityFlags::LOW_CONTRAST));
        assert!(!computed.visibility.is_human_readable());
    }

    #[test]
    fn a_link_not_overridden_by_a_visited() {
        let css = r#"
            a:link { color: #000000; }
            a:visited { color: #828282; }
        "#;
        let sheet = Stylesheet::parse(&[css.to_string()]);
        let link = ElementMatchInfo {
            tag: "a".to_string(),
            id: None,
            classes: vec![],
        };
        let computed = sheet.compute_style(
            &[],
            &link,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert_eq!(
            computed.visual_style.text_color,
            Some(CssColor::rgb(0, 0, 0))
        );
    }

    #[test]
    fn display_block_overrides_earlier_display_none() {
        let sheet = Stylesheet::parse(&["div { display: none; }".to_string()]);
        let div_el = ElementMatchInfo {
            tag: "div".to_string(),
            id: None,
            classes: vec![],
        };

        let hidden_only = sheet.compute_style(
            &[],
            &div_el,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert!(hidden_only.visibility.contains(VisibilityFlags::CLIPPED_OR_HIDDEN));
        assert!(!hidden_only.visibility.is_human_readable());

        let overridden = sheet.compute_style(
            &[],
            &div_el,
            Some("display: block"),
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert!(!overridden.visibility.contains(VisibilityFlags::CLIPPED_OR_HIDDEN));
        assert!(overridden.visibility.is_human_readable());

        for display_val in [
            "inline",
            "inline-block",
            "flex",
            "inline-flex",
            "inline-grid",
            "list-item",
            "table",
            "table-row",
            "table-cell",
            "grid",
        ] {
            let decl = format!("display: {display_val}");
            let res = sheet.compute_style(
                &[],
                &div_el,
                Some(&decl),
                VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
                &InheritedStyle::default(),
            );
            assert!(
                res.visibility.is_human_readable(),
                "expected `{decl}` to clear display:none"
            );
        }

        // HTML `hidden` / `aria-hidden` must remain hidden even if CSS sets `display: block`
        let html_hidden_preserved = sheet.compute_style(
            &[],
            &div_el,
            Some("display: block"),
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT | VisibilityFlags::CLIPPED_OR_HIDDEN,
            &InheritedStyle::default(),
        );
        assert!(
            html_hidden_preserved
                .visibility
                .contains(VisibilityFlags::CLIPPED_OR_HIDDEN)
        );
        assert!(!html_hidden_preserved.visibility.is_human_readable());
    }

    #[test]
    fn width_auto_clears_width_percent_and_rem_uses_root_font() {
        let css = r#"
            html { font-size: 75%; }
            .w-100 { width: 100%; }
            @media screen and (min-width: 30em) and (max-width: 60em) {
                .nav-item { padding-left: 99px; }
            }
            @media screen and (min-width: 60em) {
                .w-auto-l { width: auto; }
                .ph4-ns { padding-left: 2rem; padding-right: 2rem; }
            }
        "#;
        let sheet = Stylesheet::parse(&[css.to_string()]);
        let html_el = ElementMatchInfo {
            tag: "html".to_string(),
            id: None,
            classes: vec![],
        };
        let html_computed = sheet.compute_style(
            &[],
            &html_el,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert_eq!(html_computed.next_inherited.root_font_size_px, Some(12));

        let nav_item = ElementMatchInfo {
            tag: "li".to_string(),
            id: None,
            classes: vec![
                "w-100".to_string(),
                "w-auto-l".to_string(),
                "ph4-ns".to_string(),
                "nav-item".to_string(),
            ],
        };
        let computed = sheet.compute_style(
            &[html_el],
            &nav_item,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &html_computed.next_inherited,
        );
        assert_eq!(computed.visual_style.width_percent, None);
        assert_eq!(computed.layout_hints.width_px, None);
        assert_eq!(computed.visual_style.padding.left, 24);
        assert_eq!(computed.visual_style.padding.right, 24);
    }

    #[test]
    fn not_focus_hides_skip_link() {
        let css = r#"
            .mw-jump-link:not(:focus) {
                display: block;
                position: absolute;
                clip: rect(1px, 1px, 1px, 1px);
                width: 1px;
                height: 1px;
                overflow: hidden;
            }
        "#;
        let sheet = Stylesheet::parse(&[css.to_string()]);
        let skip = ElementMatchInfo {
            tag: "a".to_string(),
            id: None,
            classes: vec!["mw-jump-link".to_string()],
        };
        let computed = sheet.compute_style(
            &[],
            &skip,
            None,
            VisibilityFlags::VISIBLE | VisibilityFlags::IN_VIEWPORT,
            &InheritedStyle::default(),
        );
        assert!(computed
            .visibility
            .contains(VisibilityFlags::CLIPPED_OR_HIDDEN));
        assert!(!computed.visibility.is_human_readable());
    }
}
