use crate::vault::LocalVault;
use crate::{AuditEntry, JsPolicy, PolicyDenialReason, RuntimeConfig};
use semantic_dom::{
    ActionCapabilities, AgentSecurityPolicy, SemanticGraph, SemanticNode, SemanticNodeId,
    SemanticRole, TrustLevel,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldMapping {
    pub node_id: SemanticNodeId,
    pub field_hint: String,
    pub vault_key: String,
    pub vault_label: String,
    pub sensitive: bool,
    pub confidence: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutofillPlan {
    pub origin: String,
    pub form_id: Option<SemanticNodeId>,
    pub mappings: Vec<FieldMapping>,
    pub unmapped_inputs: Vec<(SemanticNodeId, String)>,
    pub submit_blocked_for_agent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutofillExecutionReport {
    pub origin: String,
    pub filled_count: usize,
    pub redacted_count: usize,
    pub agent_submit_denial: Option<PolicyDenialReason>,
    pub pending_human_form_id: Option<SemanticNodeId>,
    pub mapped_fields: Vec<FieldMapping>,
    pub audit_entries: Vec<AuditEntry>,
}

/// Perfil estricto de seguridad por capacidades para rellenado burocrático local:
/// concede `READ | TYPE_TEXT` exclusivamente para el origen actual, y **revoca `SUBMIT` y `CLICK`**
/// en el núcleo para impedir envíos o exfiltraciones sin clic físico humano.
pub fn bureaucratic_autofill_config(origin: &str) -> RuntimeConfig {
    RuntimeConfig {
        policy: AgentSecurityPolicy {
            min_trust_level: TrustLevel::WebContent,
            permitted_actions: ActionCapabilities::READ | ActionCapabilities::TYPE_TEXT,
            allow_sensitive_fields: true,
            require_in_viewport: false,
        },
        same_origin_only: true,
        allowed_origins: Some(vec![origin.to_string()]),
        max_actions: None,
        js: JsPolicy::no_network(),
    }
}

/// Lee el Semantic Action Graph del formulario (combinando `<label for>`, `aria-label`,
/// `placeholder`, `name`/`id` y celdas/textos adyacentes en tablas legadas) y propone
/// correspondencias locales contra `LocalVault`.
pub fn plan_semantic_autofill(graph: &SemanticGraph, vault: &LocalVault) -> AutofillPlan {
    let origin = graph
        .get(graph.root)
        .map(|n| n.provenance.origin.clone())
        .unwrap_or_default();

    let form_id = graph
        .nodes
        .iter()
        .find(|n| matches!(n.role, SemanticRole::Form) && n.visibility.is_human_readable())
        .map(|n| n.id);

    let mut mappings = Vec::new();
    let mut unmapped_inputs = Vec::new();

    for node in &graph.nodes {
        let SemanticRole::TextInput { input_type, .. } = &node.role else {
            continue;
        };
        if input_type == "hidden" || input_type == "select" || !is_chain_visible_and_trusted(graph, node.id) {
            continue;
        }

        let context = collect_input_semantic_context(graph, node);
        if let Some((vault_key, confidence)) = match_vault_key(&context, input_type)
            && let Some(entry) = vault.get(vault_key)
        {
            mappings.push(FieldMapping {
                node_id: node.id,
                field_hint: if context.is_empty() {
                    format!("input#{:?}", node.id.0)
                } else {
                    context
                },
                vault_key: entry.key.clone(),
                vault_label: entry.label.clone(),
                sensitive: entry.sensitive,
                confidence,
            });
        } else {
            unmapped_inputs.push((node.id, context));
        }
    }

    AutofillPlan {
        origin,
        form_id,
        mappings,
        unmapped_inputs,
        submit_blocked_for_agent: true,
    }
}

fn is_chain_visible_and_trusted(graph: &SemanticGraph, node_id: SemanticNodeId) -> bool {
    let mut cur = Some(node_id);
    while let Some(id) = cur {
        let Some(node) = graph.get(id) else {
            return false;
        };
        if !node.visibility.is_human_readable()
            || !node.noise.is_clean()
            || node.provenance.trust_level < TrustLevel::WebContent
        {
            return false;
        }
        cur = node.parent;
    }
    true
}

fn collect_input_semantic_context(graph: &SemanticGraph, node: &SemanticNode) -> String {
    let mut clues: Vec<String> = Vec::new();
    if let Some(lbl) = &node.label
        && !lbl.trim().is_empty()
    {
        clues.push(lbl.trim().to_string());
    }
    if let Some(fname) = &node.field_name
        && !fname.trim().is_empty()
    {
        clues.push(fname.trim().to_string());
    }

    // Buscar texto hermano previo en el mismo contenedor o celda <td> anterior en una fila <tr>
    if let Some(parent_id) = node.parent
        && let Some(parent) = graph.get(parent_id)
    {
        if let Some(pos) = parent.children.iter().position(|&c| c == node.id)
            && pos > 0
        {
            let prev_txt = subtree_visible_text(graph, parent.children[pos - 1]);
            if !prev_txt.is_empty() {
                clues.push(prev_txt);
            }
        }

        // Si el padre es una celda <td>, inspeccionar la celda <td> inmediatamente anterior en el <tr>
        if parent.visual_style.is_table_cell
            && let Some(tr_id) = parent.parent
            && let Some(tr) = graph.get(tr_id)
            && let Some(cell_pos) = tr.children.iter().position(|&c| c == parent_id)
            && cell_pos > 0
        {
            let prev_cell_txt = subtree_visible_text(graph, tr.children[cell_pos - 1]);
            if !prev_cell_txt.is_empty() {
                clues.push(prev_cell_txt);
            }
        }
    }

    clues.join(" | ")
}

fn subtree_visible_text(graph: &SemanticGraph, root: SemanticNodeId) -> String {
    let mut parts = Vec::new();
    collect_text_rec(graph, root, &mut parts);
    parts.join(" ")
}

fn collect_text_rec(graph: &SemanticGraph, id: SemanticNodeId, out: &mut Vec<String>) {
    let Some(node) = graph.get(id) else {
        return;
    };
    if !node.visibility.is_human_readable() {
        return;
    }
    if matches!(node.role, SemanticRole::Text)
        && let Some(lbl) = &node.label
        && !lbl.trim().is_empty()
    {
        out.push(lbl.trim().to_string());
    }
    for &c in &node.children {
        collect_text_rec(graph, c, out);
    }
}

fn match_vault_key(context: &str, input_type: &str) -> Option<(&'static str, u8)> {
    let lower = context.to_ascii_lowercase();

    if lower.contains("iban")
        || lower.contains("cuenta bancaria")
        || lower.contains("número de cuenta")
        || lower.contains("numero de cuenta")
        || lower.contains("cta_bnc")
    {
        return Some(("iban", 98));
    }
    if lower.contains("dni")
        || lower.contains("nif")
        || lower.contains("nie")
        || lower.contains("documento de identidad")
        || lower.contains("identificación fiscal")
        || lower.contains("identificacion fiscal")
        || lower.contains("f_doc")
    {
        return Some(("dni_nif", 98));
    }
    if input_type == "email"
        || lower.contains("correo")
        || lower.contains("e-mail")
        || lower.contains("email")
    {
        return Some(("email", 96));
    }
    if input_type == "tel"
        || lower.contains("teléfono")
        || lower.contains("telefono")
        || lower.contains("móvil")
        || lower.contains("movil")
        || lower.contains("phone")
    {
        return Some(("phone", 95));
    }
    if lower.contains("código postal")
        || lower.contains("codigo postal")
        || lower.contains("c.p.")
        || lower.contains("zip")
        || lower.contains("postal")
    {
        return Some(("postal_code", 95));
    }
    if lower.contains("ciudad")
        || lower.contains("localidad")
        || lower.contains("municipio")
        || lower.contains("población")
        || lower.contains("poblacion")
        || lower.contains("city")
    {
        return Some(("city", 92));
    }
    if lower.contains("dirección")
        || lower.contains("direccion")
        || lower.contains("domicilio")
        || lower.contains("calle")
        || lower.contains("address")
    {
        return Some(("address", 92));
    }
    if lower.contains("nombre")
        || lower.contains("apellidos")
        || lower.contains("solicitante")
        || lower.contains("titular")
        || lower.contains("full name")
    {
        return Some(("full_name", 94));
    }

    None
}
