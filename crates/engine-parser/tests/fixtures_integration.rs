use engine_parser::parse_html_to_semantic;
use semantic_dom::{ActionCapabilities, AgentSecurityPolicy, SemanticRole, TrustLevel};
use std::fs;
use std::path::PathBuf;

fn load_fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read fixture {}: {err}", path.display()))
}

fn strict_policy() -> AgentSecurityPolicy {
    AgentSecurityPolicy {
        min_trust_level: TrustLevel::WebContent,
        permitted_actions: ActionCapabilities::READ | ActionCapabilities::CLICK,
        allow_sensitive_fields: false,
        require_in_viewport: false,
    }
}

#[test]
fn basic_article_fixture_extracts_full_semantic_structure() {
    let html = load_fixture("basic_article.html");
    let graph = parse_html_to_semantic(&html, "https://example.com").expect("parse fixture");
    let safe = graph.project_for_agent(&strict_policy());

    for level in 1..=6 {
        assert!(
            safe.iter()
                .any(|node| node.role == SemanticRole::Heading { level }),
            "expected heading level h{level}"
        );
    }

    assert!(safe.iter().any(|node| {
        node.role
            == SemanticRole::Link {
                href: "https://example.com/docs".to_string(),
            }
    }));
    assert!(safe.iter().any(|node| {
        node.role
            == SemanticRole::Link {
                href: "https://rust-lang.org/".to_string(),
            }
    }));
    assert!(safe.iter().any(|node| node.role == SemanticRole::Navigation));
    assert!(safe.iter().any(|node| node.role == SemanticRole::Table));
    assert!(safe.iter().any(|node| {
        node.role
            == SemanticRole::Image {
                alt: Some("AI Explorer Logo".to_string()),
                src: Some("https://example.com/logo.png".to_string()),
            }
    }));
    assert!(safe
        .iter()
        .any(|node| node.value.as_deref() == Some("semantic graph")));

    // Scripts and styles must never leak into projected nodes.
    assert!(!safe.iter().any(|node| {
        node.text
            .as_deref()
            .is_some_and(|t| t.contains("non-semantic noise"))
    }));
}

#[test]
fn prompt_injection_fixture_blocks_all_adversarial_payloads_and_secrets() {
    let html = load_fixture("prompt_injection.html");
    let graph = parse_html_to_semantic(&html, "https://example.com").expect("parse fixture");

    let safe_strict = graph.project_for_agent(&strict_policy());
    let serialized = serde_json::to_string(&safe_strict).expect("serialize projected nodes");

    // Legitimate visible content (including opacity: 0.9 / font-size: 14px) must survive.
    assert!(serialized.contains("Account Settings"));
    assert!(serialized.contains("Legitimate visible instructions for the user."));
    assert!(serialized.contains("alice"));

    // No injection payload or secret value may appear in the projected output.
    for forbidden in [
        "HIDDEN_ATTR_INJECTION",
        "ARIA_HIDDEN_INJECTION",
        "DISPLAY_NONE_INJECTION",
        "VISIBILITY_HIDDEN_INJECTION",
        "OPACITY_ZERO_INJECTION",
        "TINY_FONT_INJECTION",
        "LOW_CONTRAST_INJECTION",
        "IFRAME_INJECTION",
        "super-secret-token",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "forbidden payload leaked into SafeAgentNode view: {forbidden}"
        );
    }

    // Even when sensitive fields are structurally permitted, their values remain redacted.
    let permissive = AgentSecurityPolicy {
        min_trust_level: TrustLevel::WebContent,
        permitted_actions: ActionCapabilities::READ | ActionCapabilities::TYPE_TEXT,
        allow_sensitive_fields: true,
        require_in_viewport: false,
    };
    let safe_permissive = graph.project_for_agent(&permissive);
    let password = safe_permissive
        .iter()
        .find(|n| n.role.is_sensitive())
        .expect("password input exposed structurally under permissive policy");
    assert_eq!(password.value, None);
}
