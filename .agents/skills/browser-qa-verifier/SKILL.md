---
name: browser-qa-verifier
description: >-
  Runs end-to-end automated and visual QA verification on the native ai-explorer-gui
  browser after code changes, testing BOTH live public WWW websites (google.com +
  search, es.wikipedia.org + Clean Reader, news.ycombinator.com, rust-lang.org +
  live Compare) AND deterministic local security/scenario fixtures (prompt injections,
  READ_ONLY store comparison, Local Vault bureaucratic autofill). Captures real
  framebuffer PNG screenshots and visually inspects every one using read_file.
---

# Browser QA Verifier Skill (`ai-explorer`)

Use this skill after any change to `semantic-dom`, `engine-parser`, `engine-layout`,
`engine-render`, `ai-runtime`, or `ai-explorer-gui` to verify both functional
behavior and real pixel output in the native desktop browser.

## Procedure

1. **Run the automated QA harness script (Live WWW + Deterministic Suite):**
   Execute [run_browser_qa.ps1](./scripts/run_browser_qa.ps1) from the workspace root:
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .agents/skills/browser-qa-verifier/scripts/run_browser_qa.ps1
   ```
   *(Pass `-SkipLiveWww` only if running completely offline with no internet access.)*

   This script automatically:
   - Runs `cargo test --offline --workspace` and `cargo clippy --offline --workspace --all-targets -- -D warnings`.
   - Builds `target/debug/ai-explorer-gui.exe`.
   - **Suite 1 (Deterministic Local HTTP + Adversarial Security & JS Fixtures):** launches a local HTTP server on `127.0.0.1` serving a search page with a real HTTP PNG logo and `/search?q=...`, runs `ai-explorer-gui.exe --gui-script target/qa_script.json`, and produces `target/qa_1..6.png` + `target/qa_report.json`.
   - **Suite 2 (Live Public WWW Navigation):** launches `ai-explorer-gui.exe --gui-script target/qa_www_script.json` against real live internet websites:
     - `https://www.google.com` (real PNG logo + direct keyboard typing `"rust programming"` + `Enter` live search)
     - `https://es.wikipedia.org/wiki/Rust_(lenguaje_de_programaci%C3%B3n)` (normal view + `Clean Reader` view)
     - `https://news.ycombinator.com` (classic nested tables + ~900 links)
     - `https://www.rust-lang.org` + live `READ_ONLY` `Compare` across real public URLs
     producing `target/qa_www_1..6.png` + `target/qa_www_report.json`.

2. **Inspect BOTH structured QA reports (`target/qa_report.json` and `target/qa_www_report.json`):**
   - `target/qa_report.json`: confirm 6 screenshots saved, `textures_loaded >= 1`, `failed_images` empty, `comparison_rows == 4`, `buy_block_verdicts` shows `Denied(ActionNotPermittedByPolicy)`, `autofill_filled == 8`, `autofill_redacted == 2`, `autofill_agent_submit_denial == "ActionNotPermittedByPolicy"`, `js_console_entries >= 2`, `js_blocked_network >= 1`.
   - `target/qa_www_report.json`: confirm all 6 live WWW screenshots saved, check `textures_loaded`, `failed_images`, `comparison_rows`, and every step's resolved URL (including Google search navigation).

3. **Visually inspect EVERY captured PNG screenshot using `read_file`:**
   - Deterministic suite:
     - `target/qa_1_search_typed.png`
     - `target/qa_2_search_results.png`
     - `target/qa_3_compare.png`
     - `target/qa_4_vault_autofill.png`
     - `target/qa_5_clean_reader.png`
     - `target/qa_6_js_app.png` (Scenario 4 JS interactive app: hydrated `"JS ACTIVO (Boa Sandbox)"`, cart incremented to `"Unidades: 2 | Total: 298 EUR"` after click, `Console` tab showing `[BLOCKED]` cross-origin fetch exfiltration, zero leaked JS prompt injections)
   - Live Public WWW suite:
     - `target/qa_www_1_google.png` (real Google PNG logo, top bar right-aligned, `"rust programming"` visibly typed in focused search box)
     - `target/qa_www_2_google_search.png` (real Google search navigation result or consent/results page)
     - `target/qa_www_3_wikipedia.png` (real Spanish Wikipedia Rust article rendering)
     - `target/qa_www_4_wikipedia_reader.png` (Wikipedia reconstructed cleanly in `Clean Reader`)
     - `target/qa_www_5_hn.png` (real Hacker News front page table layout & links)
     - `target/qa_www_6_rust_lang.png` (real `rust-lang.org` + live `Compare` check)

4. **Return a crisp structured report:**
   - **Blocking Regressions (`PASS` / `FAIL`):** crashes, failing tests, missing images on deterministic/Google home, broken input typing, overlapping chrome, or leaked prompt injections.
   - **Live WWW Compatibility Findings:** concrete visual/CSS/layout issues observed on real Google, Wikipedia, Hacker News, or Rust-lang.org so the engineering agent knows exact real-world targets to improve next.
