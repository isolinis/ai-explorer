# AI Explorer — Workspace Agent Rules

## Mandatory Browser QA Verification Policy

After any code change affecting `semantic-dom`, `engine-parser`, `engine-layout`,
`engine-render`, `ai-runtime`, or `ai-explorer-gui`, you MUST verify both
functional behavior and visual rendering before marking the task complete:

1. Delegate verification to a dedicated **`browser-qa-verifier`** subagent
   following `.agents/skills/browser-qa-verifier/SKILL.md`.
2. Ensure the QA verifier runs `.agents/skills/browser-qa-verifier/scripts/run_browser_qa.ps1`,
   which executes workspace tests, `clippy -D warnings`, **both** the
   deterministic local security/scenario suite (`target/qa_1..5.png` +
   `target/qa_report.json`) **and** the live public WWW navigation suite
   (`https://www.google.com` + search, `es.wikipedia.org` + Clean Reader,
   `news.ycombinator.com`, `www.rust-lang.org` + live `Compare`, producing
   `target/qa_www_1..6.png` + `target/qa_www_report.json`).
3. Visually inspect **all** captured PNG screenshots (`target/qa_1..5.png` and
   `target/qa_www_1..6.png`) using `read_file`.
4. Do not report a UI or engine change as finished if the QA verifier reports
   any blocking regression (missing images, clipped text, broken input focus,
   overlapping layout, or leaked prompt injections) or failing check, and always
   summarize any real-WWW compatibility findings discovered.
