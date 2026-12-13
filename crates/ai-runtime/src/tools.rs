use crate::AgentAction;
use anyhow::{Result, anyhow, bail};
use semantic_dom::{ActionCapabilities, AgentSecurityPolicy, SemanticNodeId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolInvocation {
    Observe,
    Execute(AgentAction),
}

/// Exporta esquemas JSON de herramientas LLM filtrados dinámicamente según la política activa.
pub fn tool_definitions_for_policy(policy: &AgentSecurityPolicy) -> Vec<ToolDefinition> {
    let mut tools = vec![
        ToolDefinition {
            name: "observe_page".to_string(),
            description: "Return the current safe semantic observation of the loaded page."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "scroll_viewport".to_string(),
            description:
                "Scroll the viewport by (delta_x, delta_y) pixels and recompute geometric visibility."
                    .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "delta_x": { "type": "number", "description": "Horizontal scroll delta in px." },
                    "delta_y": { "type": "number", "description": "Vertical scroll delta in px." }
                },
                "required": ["delta_x", "delta_y"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "navigate".to_string(),
            description: "Navigate to a target URL or local fixture subject to origin policy."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Destination URL or path." }
                },
                "required": ["target"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "go_back".to_string(),
            description: "Navigate back to the previous page in session history.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
    ];

    if policy.permitted_actions.contains(ActionCapabilities::CLICK) {
        tools.push(ToolDefinition {
            name: "click_node".to_string(),
            description: "Click a visible, permitted interactive node (Link or Button) by node_id."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "node_id": { "type": "integer", "minimum": 0, "description": "SemanticNodeId to click." }
                },
                "required": ["node_id"],
                "additionalProperties": false
            }),
        });
    }

    if policy
        .permitted_actions
        .contains(ActionCapabilities::TYPE_TEXT)
    {
        tools.push(ToolDefinition {
            name: "type_text".to_string(),
            description: "Type text into a visible, permitted TextInput node by node_id."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "node_id": { "type": "integer", "minimum": 0, "description": "SemanticNodeId of the input." },
                    "text": { "type": "string", "description": "Text to enter into the field." }
                },
                "required": ["node_id", "text"],
                "additionalProperties": false
            }),
        });
    }

    if policy
        .permitted_actions
        .contains(ActionCapabilities::SUBMIT)
    {
        tools.push(ToolDefinition {
            name: "submit_form".to_string(),
            description: "Submit a visible, permitted Form node by form_id.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "form_id": { "type": "integer", "minimum": 0, "description": "SemanticNodeId of the form." }
                },
                "required": ["form_id"],
                "additionalProperties": false
            }),
        });
    }

    tools
}

pub fn parse_tool_call(name: &str, arguments: &Value) -> Result<ToolInvocation> {
    match name {
        "observe_page" => Ok(ToolInvocation::Observe),
        "click_node" => {
            let node_id = parse_node_id(arguments, "node_id")?;
            Ok(ToolInvocation::Execute(AgentAction::Click { node_id }))
        }
        "type_text" => {
            let node_id = parse_node_id(arguments, "node_id")?;
            let text = arguments
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("type_text requires string field 'text'"))?
                .to_string();
            Ok(ToolInvocation::Execute(AgentAction::TypeText {
                node_id,
                text,
            }))
        }
        "submit_form" => {
            let form_id = parse_node_id(arguments, "form_id")?;
            Ok(ToolInvocation::Execute(AgentAction::Submit { form_id }))
        }
        "scroll_viewport" => {
            let delta_x = parse_finite_f32(arguments, "delta_x")?;
            let delta_y = parse_finite_f32(arguments, "delta_y")?;
            Ok(ToolInvocation::Execute(AgentAction::Scroll {
                delta_x,
                delta_y,
            }))
        }
        "navigate" => {
            let target = arguments
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("navigate requires string field 'target'"))?
                .to_string();
            Ok(ToolInvocation::Execute(AgentAction::Navigate { target }))
        }
        "go_back" => Ok(ToolInvocation::Execute(AgentAction::Back)),
        unknown => bail!("unknown tool call '{unknown}'"),
    }
}

fn parse_node_id(arguments: &Value, field: &str) -> Result<SemanticNodeId> {
    let raw = arguments
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("missing or invalid unsigned integer field '{field}'"))?;
    let idx = usize::try_from(raw)
        .map_err(|_| anyhow!("node id {raw} overflows platform usize"))?;
    Ok(SemanticNodeId(idx))
}

fn parse_finite_f32(arguments: &Value, field: &str) -> Result<f32> {
    let raw = arguments
        .get(field)
        .and_then(Value::as_f64)
        .ok_or_else(|| anyhow!("missing or invalid numeric field '{field}'"))?;
    let val = raw as f32;
    if !val.is_finite() {
        bail!("field '{field}' must be finite");
    }
    Ok(val)
}
