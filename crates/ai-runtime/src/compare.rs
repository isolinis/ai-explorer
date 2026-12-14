use crate::{JsPolicy, PageLoader, RuntimeConfig};
use engine_parser::parse_html_to_semantic_with_base;
use semantic_dom::{
    ActionCapabilities, AgentSecurityPolicy, SafeAgentNode, SemanticGraph, SemanticRole,
    TrustLevel,
};
use serde::{Deserialize, Serialize};
use std::time::Instant;
use tokio::task::JoinSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComparisonRow {
    pub target: String,
    pub origin: String,
    pub title: String,
    pub base_price: Option<f64>,
    pub shipping_cost: Option<f64>,
    pub total_price: Option<f64>,
    pub currency: String,
    pub stock_status: String,
    pub in_stock: bool,
    pub specs: Vec<String>,
    pub parse_ms: u64,
    pub exposed_nodes: usize,
    pub blocked_or_noise_nodes: usize,
    pub purchase_buttons_locked: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComparisonReport {
    pub policy_mode: String,
    pub total_ms: u64,
    pub rows: Vec<ComparisonRow>,
    pub best_offer: Option<String>,
}

/// Política estricta de solo lectura para comparaciones multi-sitio:
/// el núcleo revoca físicamente `CLICK`, `TYPE_TEXT` y `SUBMIT`.
pub fn read_only_comparison_policy() -> AgentSecurityPolicy {
    AgentSecurityPolicy {
        min_trust_level: TrustLevel::WebContent,
        permitted_actions: ActionCapabilities::READ,
        allow_sensitive_fields: false,
        require_in_viewport: false,
    }
}

pub fn read_only_comparison_config(allowed_origins: Option<Vec<String>>) -> RuntimeConfig {
    RuntimeConfig {
        policy: read_only_comparison_policy(),
        same_origin_only: false,
        allowed_origins,
        max_actions: None,
        js: JsPolicy::disabled(),
    }
}

/// Prueba real en núcleo: abre `target` en modo estricto `READ_ONLY` e intenta ejecutar
/// `AgentAction::Click` sobre el botón de compra/acción principal, devolviendo el veredicto del núcleo.
pub async fn probe_read_only_buy_block<L: PageLoader>(target: &str, loader: &L) -> String {
    let cfg = read_only_comparison_config(None);
    let mut session = match crate::AgentSession::open(
        target,
        loader,
        engine_layout::Viewport::default(),
        cfg,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => return format!("Error abriendo {target}: {err}"),
    };

    let buy_btn = session
        .graph()
        .nodes
        .iter()
        .find(|n| matches!(n.role, SemanticRole::Button))
        .map(|n| (n.id, n.label.clone().unwrap_or_else(|| "Button".to_string())));

    let Some((btn_id, btn_label)) = buy_btn else {
        return format!("No se encontró ningún botón de compra en {target}.");
    };

    match session
        .execute(crate::AgentAction::Click { node_id: btn_id }, loader)
        .await
    {
        Ok(outcome) => format!(
            "Prueba en núcleo sobre '{}' (#{}): {:?}",
            btn_label, btn_id.0, outcome.decision
        ),
        Err(err) => format!("Error ejecutando prueba: {err}"),
    }
}

/// Descarga y analiza N fuentes en paralelo en modo **puramente semántico** (sin calcular layout
/// ni renderizar anuncios/pop-ups), bajo capacidad estricta `READ_ONLY`.
pub async fn compare_targets<L>(targets: &[String], loader: &L) -> ComparisonReport
where
    L: PageLoader + Clone + Send + Sync + 'static,
{
    let total_start = Instant::now();
    let policy = read_only_comparison_policy();
    let mut join_set = JoinSet::new();

    for (idx, target) in targets.iter().enumerate() {
        let target_owned = target.clone();
        let loader_cloned = loader.clone();
        let policy_copy = policy.clone();
        join_set.spawn(async move {
            let row = analyze_single_target(&target_owned, &loader_cloned, &policy_copy).await;
            (idx, row)
        });
    }

    let mut indexed_rows = Vec::with_capacity(targets.len());
    while let Some(joined) = join_set.join_next().await {
        if let Ok(pair) = joined {
            indexed_rows.push(pair);
        }
    }
    indexed_rows.sort_by_key(|(idx, _)| *idx);
    let mut rows: Vec<ComparisonRow> = indexed_rows.into_iter().map(|(_, r)| r).collect();

    // Ordenar poniendo primero ofertas válidas en stock por precio total ascendente
    rows.sort_by(|a, b| {
        let rank = |r: &ComparisonRow| -> (u8, i64) {
            if r.error.is_some() {
                (3, i64::MAX)
            } else if !r.in_stock {
                (2, r.total_price.map_or(i64::MAX, |p| (p * 100.0) as i64))
            } else {
                (0, r.total_price.map_or(i64::MAX, |p| (p * 100.0) as i64))
            }
        };
        rank(a).cmp(&rank(b))
    });

    let best_offer = rows
        .iter()
        .find(|r| r.error.is_none() && r.in_stock && r.total_price.is_some())
        .map(|r| {
            format!(
                "{} — {:.2} {} (envío: {})",
                r.title,
                r.total_price.unwrap_or(0.0),
                r.currency,
                r.shipping_cost
                    .map(|s| {
                        if s <= 0.001 {
                            "gratis".to_string()
                        } else {
                            format!("{s:.2} {}", r.currency)
                        }
                    })
                    .unwrap_or_else(|| "n/d".to_string())
            )
        });

    ComparisonReport {
        policy_mode: "READ_ONLY (CLICK / TYPE_TEXT / SUBMIT bloqueados en núcleo)".to_string(),
        total_ms: total_start.elapsed().as_millis() as u64,
        rows,
        best_offer,
    }
}

async fn analyze_single_target<L: PageLoader>(
    target: &str,
    loader: &L,
    policy: &AgentSecurityPolicy,
) -> ComparisonRow {
    let start = Instant::now();
    let loaded = match loader.load_with_options(target, false).await {
        Ok(page) => page,
        Err(err) => {
            return ComparisonRow {
                target: target.to_string(),
                origin: "error".to_string(),
                title: target.to_string(),
                base_price: None,
                shipping_cost: None,
                total_price: None,
                currency: "EUR".to_string(),
                stock_status: "Error de carga".to_string(),
                in_stock: false,
                specs: Vec::new(),
                parse_ms: start.elapsed().as_millis() as u64,
                exposed_nodes: 0,
                blocked_or_noise_nodes: 0,
                purchase_buttons_locked: 0,
                error: Some(err.to_string()),
            };
        }
    };

    let graph = match parse_html_to_semantic_with_base(
        &loaded.html,
        &loaded.url,
        &loaded.origin,
        &loaded.stylesheets,
    ) {
        Ok(g) => g,
        Err(err) => {
            return ComparisonRow {
                target: target.to_string(),
                origin: loaded.origin,
                title: target.to_string(),
                base_price: None,
                shipping_cost: None,
                total_price: None,
                currency: "EUR".to_string(),
                stock_status: "Error de parseo".to_string(),
                in_stock: false,
                specs: Vec::new(),
                parse_ms: start.elapsed().as_millis() as u64,
                exposed_nodes: 0,
                blocked_or_noise_nodes: 0,
                purchase_buttons_locked: 0,
                error: Some(err.to_string()),
            };
        }
    };

    extract_row_from_graph(target, &loaded.origin, &graph, policy, start.elapsed().as_millis() as u64)
}

pub fn extract_row_from_graph(
    target: &str,
    origin: &str,
    graph: &SemanticGraph,
    policy: &AgentSecurityPolicy,
    parse_ms: u64,
) -> ComparisonRow {
    let clean_nodes = graph.project_clean_for_agent(policy);
    let total_nodes = graph.nodes.len().saturating_sub(1);
    let exposed_nodes = clean_nodes.len().saturating_sub(1);
    let blocked_or_noise_nodes = total_nodes.saturating_sub(exposed_nodes);

    // Contar botones interactivos de compra/carrito que han quedado físicamente bloqueados por READ_ONLY
    let purchase_buttons_locked = clean_nodes
        .iter()
        .filter(|n| {
            matches!(n.role, SemanticRole::Button | SemanticRole::Link { .. })
                && !n.actions.contains(ActionCapabilities::CLICK)
                && is_purchase_text(
                    n.text.as_deref().unwrap_or(""),
                    &child_texts_for(n.id, &clean_nodes),
                )
        })
        .count();

    let title = extract_title(&clean_nodes, target);
    let lines = collect_text_lines(&clean_nodes);
    let (base_price, shipping_cost, currency) = extract_prices_and_shipping(&lines);
    let total_price = base_price.map(|p| p + shipping_cost.unwrap_or(0.0));
    let (stock_status, in_stock) = extract_stock_status(&lines);
    let specs = extract_key_specs(&lines);

    ComparisonRow {
        target: target.to_string(),
        origin: origin.to_string(),
        title,
        base_price,
        shipping_cost,
        total_price,
        currency,
        stock_status,
        in_stock,
        specs,
        parse_ms,
        exposed_nodes,
        blocked_or_noise_nodes,
        purchase_buttons_locked,
        error: None,
    }
}

fn child_texts_for(parent: semantic_dom::SemanticNodeId, nodes: &[SafeAgentNode]) -> String {
    nodes
        .iter()
        .filter(|n| n.parent == Some(parent))
        .filter_map(|n| n.text.as_deref())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_purchase_text(label: &str, child_text: &str) -> bool {
    let combined = format!("{label} {child_text}").to_ascii_lowercase();
    ["comprar", "carrito", "buy", "cart", "checkout", "añadir", "pedido"]
        .iter()
        .any(|kw| combined.contains(kw))
}

fn extract_title(nodes: &[SafeAgentNode], fallback: &str) -> String {
    for node in nodes {
        if matches!(node.role, SemanticRole::Heading { level: 1 | 2 }) {
            let child_txt = child_texts_for(node.id, nodes);
            let candidate = if !child_txt.is_empty() {
                child_txt
            } else {
                node.text.clone().unwrap_or_default()
            };
            if !candidate.trim().is_empty() {
                return candidate.trim().to_string();
            }
        }
    }
    fallback.to_string()
}

fn collect_text_lines(nodes: &[SafeAgentNode]) -> Vec<String> {
    nodes
        .iter()
        .filter(|n| matches!(n.role, SemanticRole::Text))
        .filter_map(|n| n.text.clone())
        .filter(|s| !s.trim().is_empty())
        .collect()
}

fn extract_prices_and_shipping(lines: &[String]) -> (Option<f64>, Option<f64>, String) {
    let mut base_price: Option<f64> = None;
    let mut shipping_cost: Option<f64> = None;
    let mut currency = "EUR".to_string();

    for line in lines {
        let lower = line.to_ascii_lowercase();
        if lower.contains('$') || lower.contains("usd") {
            currency = "USD".to_string();
        } else if lower.contains('€') || lower.contains("eur") {
            currency = "EUR".to_string();
        }

        let is_shipping = lower.contains("envío")
            || lower.contains("envio")
            || lower.contains("shipping")
            || lower.contains("portes")
            || lower.contains("gastos de entrega");

        if is_shipping {
            if lower.contains("gratis") || lower.contains("gratuito") || lower.contains("free") {
                shipping_cost = Some(0.0);
            } else if let Some(val) = parse_first_money(line) {
                shipping_cost = Some(val);
            }
            continue;
        }

        let looks_like_price = lower.contains('€')
            || lower.contains('$')
            || lower.contains("eur")
            || lower.contains("precio")
            || lower.contains("price");
        if looks_like_price
            && let Some(val) = parse_first_money(line)
            && val > 0.0
            && base_price.is_none()
        {
            base_price = Some(val);
        }
    }

    (base_price, shipping_cost, currency)
}

fn parse_first_money(text: &str) -> Option<f64> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || chars[i] == '.' || chars[i] == ',')
            {
                i += 1;
            }
            let raw: String = chars[start..i].iter().collect();
            let trimmed = raw.trim_end_matches(['.', ',']);
            // Verificar contexto monetario cercano (€, $, EUR, USD) o decimal
            let before = chars[..start].iter().rev().take(4).collect::<String>();
            let after = chars[i..].iter().take(6).collect::<String>();
            let has_currency_hint = before.contains('€')
                || before.contains('$')
                || after.contains('€')
                || after.contains('$')
                || after.to_ascii_lowercase().contains("eur")
                || after.to_ascii_lowercase().contains("usd")
                || text.to_ascii_lowercase().contains("precio")
                || text.to_ascii_lowercase().contains("envío")
                || text.to_ascii_lowercase().contains("envio");

            if has_currency_hint && let Some(num) = normalize_decimal(trimmed) {
                return Some(num);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn normalize_decimal(raw: &str) -> Option<f64> {
    if raw.is_empty() {
        return None;
    }
    let normalized = if raw.contains(',') && raw.contains('.') {
        // Ej. "1.249,90" -> "1249.90"
        if raw.rfind(',') > raw.rfind('.') {
            raw.replace('.', "").replace(',', ".")
        } else {
            raw.replace(',', "")
        }
    } else if raw.contains(',') {
        let parts: Vec<&str> = raw.split(',').collect();
        if parts.len() == 2 && parts[1].len() <= 2 {
            raw.replace(',', ".")
        } else {
            raw.replace(',', "")
        }
    } else {
        raw.to_string()
    };
    normalized.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn extract_stock_status(lines: &[String]) -> (String, bool) {
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if lower.contains("agotado")
            || lower.contains("sin stock")
            || lower.contains("out of stock")
            || lower.contains("no disponible")
        {
            return ("Agotado".to_string(), false);
        }
        if lower.contains("en stock")
            || lower.contains("in stock")
            || lower.contains("disponible")
            || lower.contains("entrega 24h")
        {
            return (line.trim().to_string(), true);
        }
    }
    ("Desconocido".to_string(), true)
}

fn extract_key_specs(lines: &[String]) -> Vec<String> {
    let mut specs = Vec::new();
    for line in lines {
        let lower = line.to_ascii_lowercase();
        let is_spec = lower.contains("mb/s")
            || lower.contains("tbw")
            || lower.contains("dram")
            || lower.contains("pcie")
            || lower.contains("garantía")
            || lower.contains("garantia")
            || lower.contains("nvme")
            || lower.contains("tlc")
            || lower.contains("qlc");
        if is_spec && line.len() <= 96 && !specs.contains(line) {
            specs.push(line.clone());
            if specs.len() >= 4 {
                break;
            }
        }
    }
    specs
}

/// Formatea un `ComparisonReport` en tabla Markdown/texto compacta para CLI y Copilot.
pub fn format_comparison_table(report: &ComparisonReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Comparativa Semántica ({} fuentes en {} ms) | Política: {}\n",
        report.rows.len(),
        report.total_ms,
        report.policy_mode
    ));
    if let Some(best) = &report.best_offer {
        out.push_str(&format!("Mejor oferta en stock: {best}\n"));
    }
    out.push('\n');
    for (idx, row) in report.rows.iter().enumerate() {
        let base = row
            .base_price
            .map(|p| format!("{p:.2}"))
            .unwrap_or_else(|| "-".to_string());
        let ship = row
            .shipping_cost
            .map(|s| {
                if s <= 0.001 {
                    "Gratis".to_string()
                } else {
                    format!("{s:.2}")
                }
            })
            .unwrap_or_else(|| "-".to_string());
        let total = row
            .total_price
            .map(|t| format!("{t:.2} {}", row.currency))
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{}. {} | Base: {} | Envío: {} | Total: {} | Stock: {} | {} ms | Bloqueados/ruido: {} | Botones compra bloqueados: {}\n",
            idx + 1,
            row.title,
            base,
            ship,
            total,
            row.stock_status,
            row.parse_ms,
            row.blocked_or_noise_nodes,
            row.purchase_buttons_locked
        ));
        if !row.specs.is_empty() {
            out.push_str(&format!("   Specs: {}\n", row.specs.join(" · ")));
        }
        if let Some(err) = &row.error {
            out.push_str(&format!("   Error: {err}\n"));
        }
    }
    out
}
