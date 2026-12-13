use ai_runtime::{
    AgentAction, AgentObservation, ToolDefinition, ToolInvocation, parse_tool_call,
};
use anyhow::{Result, anyhow};
use engine_render::{DisplayList, RenderNodeStatus};
use semantic_dom::{ActionCapabilities, SemanticNodeId, SemanticRole};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct CopilotPlan {
    pub reply: String,
    pub actions: Vec<AgentAction>,
}

#[derive(Debug, Clone)]
pub struct LlmSettings {
    pub enabled: bool,
    pub endpoint: String,
    pub model: String,
    pub api_key: String,
}

impl Default for LlmSettings {
    fn default() -> Self {
        let api_key = std::env::var("AI_EXPLORER_API_KEY")
            .or_else(|_| std::env::var("OPENAI_API_KEY"))
            .unwrap_or_default();
        Self {
            enabled: false,
            endpoint: "http://localhost:11434/v1/chat/completions".to_string(),
            model: "llama3.2".to_string(),
            api_key,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmTurnResult {
    pub assistant_text: Option<String>,
    pub invocations: Vec<ToolInvocation>,
}

/// Copilot determinista offline (0 API keys): interpreta comandos naturales y resúmenes seguros.
pub fn interpret_prompt(
    prompt: &str,
    observation: &AgentObservation,
    display_list: &DisplayList,
) -> CopilotPlan {
    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();

    if trimmed.is_empty() || lower == "help" || lower == "?" {
        return CopilotPlan {
            reply: "Built-in Copilot commands:\n\
                    - summarize : summarize safe visible content & security stats\n\
                    - audit     : report blocked/occluded/sensitive threats\n\
                    - find <q>  : find matching safe nodes by text or role\n\
                    - click <id|label> : click a visible button or link\n\
                    - type <id> <text> : type into a permitted input\n\
                    - submit [form_id] : submit a form\n\
                    - scroll down|up|<dx> <dy> : scroll viewport\n\
                    - go <url> | back : navigate or go back"
                .to_string(),
            actions: Vec::new(),
        };
    }

    if lower.starts_with("summar") || lower.contains("what is on") {
        return CopilotPlan {
            reply: build_summary(observation, display_list),
            actions: Vec::new(),
        };
    }

    if lower.starts_with("audit") || lower.contains("threat") || lower.contains("security") {
        return CopilotPlan {
            reply: build_security_report(observation, display_list),
            actions: Vec::new(),
        };
    }

    if let Some(query) = trimmed
        .strip_prefix("find ")
        .or_else(|| trimmed.strip_prefix("search "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return CopilotPlan {
            reply: find_matching_nodes(query, observation),
            actions: Vec::new(),
        };
    }

    if lower == "back" || lower == "go back" {
        return CopilotPlan {
            reply: "Navigating back in session history.".to_string(),
            actions: vec![AgentAction::Back],
        };
    }

    if let Some(target) = trimmed
        .strip_prefix("go ")
        .or_else(|| trimmed.strip_prefix("open "))
        .or_else(|| trimmed.strip_prefix("navigate "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return CopilotPlan {
            reply: format!("Navigating to {target} (subject to origin policy)."),
            actions: vec![AgentAction::Navigate {
                target: target.to_string(),
            }],
        };
    }

    if lower.starts_with("scroll") {
        return parse_scroll_prompt(&lower);
    }

    if let Some(rest) = trimmed.strip_prefix("click ").map(str::trim) {
        if let Ok(id) = rest.trim_start_matches('#').parse::<usize>() {
            return CopilotPlan {
                reply: format!("Clicking node #{id} through AgentSession."),
                actions: vec![AgentAction::Click {
                    node_id: SemanticNodeId(id),
                }],
            };
        }
        if let Some(found_id) = find_clickable_by_label(rest, observation) {
            return CopilotPlan {
                reply: format!("Matched '{rest}' -> clicking node #{}.", found_id.0),
                actions: vec![AgentAction::Click { node_id: found_id }],
            };
        }
        return CopilotPlan {
            reply: format!("No visible clickable node matched '{rest}'."),
            actions: Vec::new(),
        };
    }

    if let Some(rest) = trimmed.strip_prefix("type ").map(str::trim) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let id_str = parts.next().unwrap_or("").trim_start_matches('#');
        let text = parts.next().map(str::trim).unwrap_or("");
        if let Ok(id) = id_str.parse::<usize>()
            && !text.is_empty()
        {
            return CopilotPlan {
                reply: format!("Typing into node #{id} through AgentSession."),
                actions: vec![AgentAction::TypeText {
                    node_id: SemanticNodeId(id),
                    text: text.to_string(),
                }],
            };
        }
        return CopilotPlan {
            reply: "Usage: type <node_id> <text>".to_string(),
            actions: Vec::new(),
        };
    }

    if lower == "submit" || lower.starts_with("submit ") {
        let explicit_id = trimmed
            .strip_prefix("submit")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| s.trim_start_matches('#').parse::<usize>().ok())
            .map(SemanticNodeId);
        let target_form = explicit_id.or_else(|| {
            observation
                .nodes
                .iter()
                .find(|n| matches!(n.role, SemanticRole::Form))
                .map(|n| n.id)
        });
        if let Some(form_id) = target_form {
            return CopilotPlan {
                reply: format!("Submitting form #{} through AgentSession.", form_id.0),
                actions: vec![AgentAction::Submit { form_id }],
            };
        }
        return CopilotPlan {
            reply: "No visible Form node found on this page.".to_string(),
            actions: Vec::new(),
        };
    }

    // Fallback: buscar texto relevante y sugerir comandos
    CopilotPlan {
        reply: format!(
            "{}\n\nTip: try 'summarize', 'audit', 'find <text>', 'click <id|text>', 'scroll down', or enable BYO-Key LLM mode.",
            find_matching_nodes(trimmed, observation)
        ),
        actions: Vec::new(),
    }
}

fn build_summary(observation: &AgentObservation, display_list: &DisplayList) -> String {
    let mut heading_texts = Vec::new();
    for node in &observation.nodes {
        if matches!(node.role, SemanticRole::Heading { .. }) {
            for child in &observation.nodes {
                if child.parent == Some(node.id)
                    && let Some(text) = &child.text
                {
                    heading_texts.push(text.as_str());
                }
            }
        }
    }

    let interactive_count = observation
        .nodes
        .iter()
        .filter(|n| {
            n.actions.intersects(
                ActionCapabilities::CLICK
                    | ActionCapabilities::TYPE_TEXT
                    | ActionCapabilities::SUBMIT,
            )
        })
        .count();

    let headings_line = if heading_texts.is_empty() {
        "(none)".to_string()
    } else {
        heading_texts.join(" | ")
    };

    format!(
        "Page Summary ({})\n- Origin: {}\n- Safe nodes: {} / {} total ({} interactive)\n- Blocked/filtered nodes: {}\n- Headings: {}",
        observation.url,
        observation.origin,
        observation.nodes.len(),
        observation.total_nodes,
        interactive_count,
        display_list.blocked_count,
        headings_line
    )
}

fn build_security_report(observation: &AgentObservation, display_list: &DisplayList) -> String {
    let mut hidden = 0usize;
    let mut untrusted = 0usize;
    let mut sensitive = 0usize;
    let mut off_vp = 0usize;

    for meta in &display_list.nodes {
        match meta.status {
            RenderNodeStatus::BlockedHidden => hidden += 1,
            RenderNodeStatus::BlockedUntrusted => untrusted += 1,
            RenderNodeStatus::BlockedSensitive => sensitive += 1,
            RenderNodeStatus::OutsideViewport => off_vp += 1,
            RenderNodeStatus::Allowed => {}
        }
    }

    let total_blocked = display_list.blocked_count;
    format!(
        "Security X-Ray Report for {}\n- Total blocked/filtered nodes: {}\n- Visible overlay diagnostics: hidden/occluded={}, untrusted={}, sensitive={}, off-viewport={}\n- Safe nodes exposed to LLM: {}\n(Enable 'Security X-Ray' to see dashed red/purple/amber boxes on canvas.)",
        observation.origin,
        total_blocked,
        hidden,
        untrusted,
        sensitive,
        off_vp,
        observation.nodes.len()
    )
}

fn find_matching_nodes(query: &str, observation: &AgentObservation) -> String {
    let needle = query.to_ascii_lowercase();
    let matches: Vec<String> = observation
        .nodes
        .iter()
        .filter(|n| {
            n.text
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                || n.value
                    .as_deref()
                    .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                || n.role.to_string().to_ascii_lowercase().contains(&needle)
        })
        .take(10)
        .map(|n| {
            format!(
                "  #{} {} — {}",
                n.id.0,
                n.role,
                n.text.as_deref().unwrap_or("(no label)")
            )
        })
        .collect();

    if matches.is_empty() {
        format!("No safe nodes matched '{query}'.")
    } else {
        format!("Matches for '{query}':\n{}", matches.join("\n"))
    }
}

fn find_clickable_by_label(label: &str, observation: &AgentObservation) -> Option<SemanticNodeId> {
    let needle = label.to_ascii_lowercase();
    for node in &observation.nodes {
        if !node.actions.contains(ActionCapabilities::CLICK) {
            continue;
        }
        if node
            .text
            .as_deref()
            .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
        {
            return Some(node.id);
        }
        // También comprobar texto hijo directo (e.g., <button>Save</button> o <a>Docs</a>)
        let child_matches = observation.nodes.iter().any(|c| {
            c.parent == Some(node.id)
                && c.text
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
        });
        if child_matches {
            return Some(node.id);
        }
    }
    None
}

fn parse_scroll_prompt(lower: &str) -> CopilotPlan {
    let rest = lower.strip_prefix("scroll").unwrap_or("").trim();
    if rest.is_empty() || rest == "down" {
        return CopilotPlan {
            reply: "Scrolling down 450px.".to_string(),
            actions: vec![AgentAction::Scroll {
                delta_x: 0.0,
                delta_y: 450.0,
            }],
        };
    }
    if rest == "up" {
        return CopilotPlan {
            reply: "Scrolling up 450px.".to_string(),
            actions: vec![AgentAction::Scroll {
                delta_x: 0.0,
                delta_y: -450.0,
            }],
        };
    }
    let nums: Vec<f32> = rest
        .split_whitespace()
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    if nums.len() == 2 {
        return CopilotPlan {
            reply: format!("Scrolling by ({:.0}, {:.0}).", nums[0], nums[1]),
            actions: vec![AgentAction::Scroll {
                delta_x: nums[0],
                delta_y: nums[1],
            }],
        };
    }
    CopilotPlan {
        reply: "Usage: scroll down | scroll up | scroll <dx> <dy>".to_string(),
        actions: Vec::new(),
    }
}

/// Invoca un endpoint OpenAI/Ollama compatible con nuestras herramientas `ai-runtime` filtradas por política.
pub async fn run_llm_turn(
    settings: &LlmSettings,
    user_prompt: &str,
    observation: &AgentObservation,
    tools: &[ToolDefinition],
) -> Result<LlmTurnResult> {
    let openai_tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect();

    let obs_json = serde_json::to_string(observation)?;
    let body = json!({
        "model": settings.model,
        "messages": [
            {
                "role": "system",
                "content": format!(
                    "You are the AI Explorer browser copilot. {} Use tool calls when asked to interact with the page.",
                    observation.untrusted_content_notice
                )
            },
            {
                "role": "user",
                "content": format!("Current safe observation JSON:\n{obs_json}\n\nUser request: {user_prompt}")
            }
        ],
        "tools": openai_tools,
        "tool_choice": "auto"
    });

    let client = engine_net::build_http_client()?;
    let payload_str = serde_json::to_string(&body)?;
    let mut req = client
        .post(&settings.endpoint)
        .header("Content-Type", "application/json")
        .body(payload_str);
    if !settings.api_key.trim().is_empty() {
        req = req.bearer_auth(settings.api_key.trim());
    }

    let response = req.send().await?.error_for_status()?;
    let raw_text = response.text().await?;
    let payload: Value = serde_json::from_str(&raw_text)?;
    parse_openai_response(&payload)
}

pub fn parse_openai_response(payload: &Value) -> Result<LlmTurnResult> {
    let message = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("message"))
        .ok_or_else(|| anyhow!("LLM response missing choices[0].message"))?;

    let assistant_text = message
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut invocations = Vec::new();
    if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in tool_calls {
            let func = call
                .get("function")
                .ok_or_else(|| anyhow!("tool_call missing 'function' object"))?;
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("tool_call.function missing 'name'"))?;
            let args_val = match func.get("arguments") {
                Some(Value::String(raw)) => serde_json::from_str::<Value>(raw)?,
                Some(other) => other.clone(),
                None => json!({}),
            };
            invocations.push(parse_tool_call(name, &args_val)?);
        }
    }

    Ok(LlmTurnResult {
        assistant_text,
        invocations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai_runtime::{AgentSession, RuntimeConfig};
    use engine_layout::Viewport;
    use engine_render::{RenderOptions, build_display_list};

    #[test]
    fn deterministic_copilot_handles_summarize_audit_and_fuzzy_click() {
        let html = r#"
            <main>
              <h1>Welcome</h1>
              <button>Continue Checkout</button>
              <div style="display: none">Hidden Trap</div>
            </main>
        "#;

        let session = AgentSession::from_html(
            "https://example.com",
            "https://example.com",
            html,
            Viewport::default(),
            RuntimeConfig::strict_default(),
        )
        .expect("session");
        let obs = session.observe();
        let dl = build_display_list(
            session.graph(),
            session.layout_tree(),
            &session.config().policy,
            &RenderOptions {
                show_security_overlay: true,
                ..RenderOptions::default()
            },
        );

        let summary = interpret_prompt("summarize", &obs, &dl);
        assert!(summary.reply.contains("Welcome"));
        assert!(summary.actions.is_empty());

        let audit = interpret_prompt("audit", &obs, &dl);
        assert!(audit.reply.contains("Security X-Ray Report"));

        let click = interpret_prompt("click checkout", &obs, &dl);
        assert_eq!(click.actions.len(), 1);
        assert!(matches!(click.actions[0], AgentAction::Click { .. }));

        let scroll = interpret_prompt("scroll down", &obs, &dl);
        assert_eq!(
            scroll.actions,
            vec![AgentAction::Scroll {
                delta_x: 0.0,
                delta_y: 450.0,
            }]
        );
    }

    #[test]
    fn parses_openai_compatible_tool_call_response() {
        let payload = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Clicking the docs link now.",
                    "tool_calls": [
                        {
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "click_node",
                                "arguments": "{\"node_id\": 4}"
                            }
                        },
                        {
                            "id": "call_2",
                            "type": "function",
                            "function": {
                                "name": "scroll_viewport",
                                "arguments": {"delta_x": 0, "delta_y": 300}
                            }
                        }
                    ]
                }
            }]
        });

        let parsed = parse_openai_response(&payload).expect("parse response");
        assert_eq!(
            parsed.assistant_text.as_deref(),
            Some("Clicking the docs link now.")
        );
        assert_eq!(
            parsed.invocations,
            vec![
                ToolInvocation::Execute(AgentAction::Click {
                    node_id: SemanticNodeId(4),
                }),
                ToolInvocation::Execute(AgentAction::Scroll {
                    delta_x: 0.0,
                    delta_y: 300.0,
                }),
            ]
        );
    }
}
