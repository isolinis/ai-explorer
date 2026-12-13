# ai-explorer

An AI-first semantic browser engine in Rust designed to protect LLM agents against prompt-injection, hidden/occluded DOM traps, cross-origin iframe payloads, and sensitive credential leakage.

## Architecture

```text
engine-net -> engine-parser -> engine-layout (Taffy) -> semantic-dom
                                     |                        |
                                     +-----> engine-render <--+
                                     |         (DisplayList, SVG SoM, ASCII)
                                     +-----> ai-runtime <-----+
                                               (AgentSession, Policy Gate, AuditLog, LLM Tools)
                                                    |
                                             ai-explorer-cli
```

| Crate | Purpose |
| :--- | :--- |
| `semantic-dom` | Core `SemanticGraph`, `VisibilityFlags`, `Provenance`/`TrustLevel`, `ActionCapabilities`, `LayoutHints`, and top-down `project_for_agent` pruning & secret redaction. |
| `engine-net` | Async HTTP/HTTPS page fetcher (`reqwest`) and `url::Url`-based origin extraction. |
| `engine-parser` | HTML5 (`html5ever`) semantic extractor, inline CSS visibility & geometric hint parser, relative URL/iframe origin resolution. |
| `engine-layout` | Taffy-backed 2D box layout engine computing real bounding boxes, ancestor `overflow: hidden` clips, `IN_VIEWPORT`, off-screen/zero-size `CLIPPED_OR_HIDDEN`, and paint-order `OCCLUDED` detection. |
| `engine-render` | Backend-agnostic `DisplayList`, standalone SVG renderer with Set-of-Marks (`#id`) badges and security diagnostic overlays, plus ASCII terminal wireframe preview. |
| `ai-runtime` | Policy-enforced `AgentSession` with ancestor-chain security guards, `PageLoader` abstraction, origin/budget limits, redacted `AuditEntry` logs, and policy-filtered LLM tool JSON schemas. |
| `ai-explorer-cli` | CLI supporting one-shot inspection, JSON export, SVG/ASCII visual rendering, scripted `--actions` execution, and an interactive `--repl`. |
| `ai-explorer-gui` | Native Rust desktop browser (`eframe`/`egui`) rendering `DisplayList` with clickable Set-of-Marks badges, Security X-Ray overlay, live policy switches, audit log, offline Copilot, and optional BYO-key Ollama/OpenAI tool calling. |

## Quick Start

Requires Rust with **Edition 2024** support (Rust 1.85+).

```bash
git clone https://github.com/isolinis/ai-explorer.git
cd ai-explorer
cargo test --workspace
```

### 1. Launch the Native Desktop Browser (`ai-explorer-gui`)

```bash
cargo run -p ai-explorer-gui
```

Or open a specific URL/fixture directly:

```bash
cargo run -p ai-explorer-gui -- https://example.com
```

Inside the desktop window:
- Use the **Demos ▾** menu or address bar to load live sites or security fixtures.
- Toggle **X-Ray** and **#ID** in the top bar to see Set-of-Marks badges and dashed red/purple/amber security diagnostic boxes for blocked prompt-injection/iframe/sensitive traps.
- Click elements or scroll directly on the semantic canvas—every action goes through `ai-runtime`'s policy gate and is recorded in the **Audit** tab.
- Use the **Copilot** tab offline (`summarize`, `audit`, `find <text>`, `click <id|text>`, `scroll down`) or enable **Live LLM Settings** with a local Ollama or OpenAI-compatible endpoint.

### 2. View CLI Help

```bash
cargo run -p ai-explorer-cli -- --help
```

### 2. Inspect a Live Website with Layout Bounds

```bash
cargo run -p ai-explorer-cli -- --show-layout https://example.com
```

### 3. Test Prompt-Injection & Geometric Layout Defenses

Terminal ASCII wireframe with security overlay enabled:

```bash
cargo run -p ai-explorer-cli -- --render-ascii --security-overlay tests/fixtures/layout_attacks.html
```

Render a standalone SVG (with Set-of-Marks `#id` badges + dashed security overlay) and open it in your browser:

```powershell
# Windows PowerShell
cargo run -p ai-explorer-cli -- --render-svg target/demo.svg --security-overlay tests/fixtures/layout_attacks.html
Start-Process target/demo.svg
```

```bash
# macOS / Linux
cargo run -p ai-explorer-cli -- --render-svg target/demo.svg --security-overlay tests/fixtures/layout_attacks.html
open target/demo.svg      # macOS (or xdg-open target/demo.svg on Linux)
```

### 4. Run the Sample `--actions` Script

Executes 5 steps on `tests/fixtures/interactive_form.html` (types into search, submits form, demonstrates policy denial on a password field, scrolls to reveal a below-the-fold button, and clicks it):

```bash
cargo run -p ai-explorer-cli -- \
  --viewport-only --allow-type --allow-submit \
  --actions tests/fixtures/sample_actions.json \
  tests/fixtures/interactive_form.html
```

Add `--json` for machine-readable outcomes, observation, and audit log.

### 5. Interactive Agent REPL

```bash
cargo run -p ai-explorer-cli -- \
  --repl --viewport-only --allow-type --allow-submit \
  tests/fixtures/interactive_form.html
```

Useful REPL commands:
- `observe` — show current safe nodes
- `type 8 hello world` — type into node `#8` (`Search Query`)
- `submit 7` — submit form `#7`
- `scroll 0 900` — scroll viewport and recompute `IN_VIEWPORT`
- `click 14` — click below-the-fold button `#14`
- `overlay on` / `ascii` / `render target/step.svg` — visual inspection
- `tools` / `audit` / `help` / `quit`

### 6. Export Policy-Filtered LLM Tool Schemas

```bash
cargo run -p ai-explorer-cli -- --print-tools --allow-type --allow-submit
```

## Troubleshooting

### Windows behind a local/corporate HTTPS proxy

If `cargo` fails fetching crates on Windows with Schannel `SEC_E_UNTRUSTED_ROOT` or `revocation status is unknown`, configure Cargo's TLS env vars before building:

```powershell
$env:CARGO_HTTP_CAINFO = $env:SSL_CERT_FILE
$env:CARGO_HTTP_CHECK_REVOKE = "false"
cargo test --workspace
```
