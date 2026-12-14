use anyhow::{Result, anyhow};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GuiScriptStep {
    WaitMs {
        ms: u64,
    },
    Navigate {
        target: String,
    },
    FocusAndType {
        text: String,
        #[serde(default)]
        input_index: usize,
    },
    PressEnter,
    SetView {
        view: String,
    },
    SetTab {
        tab: String,
    },
    ClickLabel {
        label: String,
    },
    RunCompare {
        targets: Vec<String>,
    },
    ProbeBuyBlock {
        target: String,
    },
    RunAutofill,
    Screenshot {
        path: String,
    },
    Quit {
        #[serde(default)]
        report_path: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct QaStepLog {
    pub step: usize,
    pub op: String,
    pub url: String,
    pub textures_loaded: usize,
    pub images_failed: usize,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QaRunReport {
    pub screenshots_saved: Vec<String>,
    pub final_url: String,
    pub textures_loaded: usize,
    pub failed_images: Vec<(String, String)>,
    pub comparison_rows: usize,
    pub comparison_best_offer: Option<String>,
    pub buy_block_verdicts: Vec<(String, String)>,
    pub autofill_filled: Option<usize>,
    pub autofill_redacted: Option<usize>,
    pub autofill_agent_submit_denial: Option<String>,
    pub js_console_entries: usize,
    pub js_blocked_network: usize,
    pub steps: Vec<QaStepLog>,
}

pub struct GuiScriptRunner {
    queue: VecDeque<GuiScriptStep>,
    next_ready: Instant,
    step_counter: usize,
    pub pending_screenshot: Option<(String, Instant)>,
    pub screenshots_saved: Vec<String>,
    pub logs: Vec<QaStepLog>,
}

impl GuiScriptRunner {
    pub fn from_file(path: &str) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .map_err(|err| anyhow!("failed to read --gui-script '{path}': {err}"))?;
        Self::from_json(&raw)
    }

    pub fn from_json(raw: &str) -> Result<Self> {
        let steps: Vec<GuiScriptStep> = serde_json::from_str(raw)?;
        Ok(Self {
            queue: steps.into(),
            next_ready: Instant::now() + Duration::from_millis(400),
            step_counter: 0,
            pending_screenshot: None,
            screenshots_saved: Vec::new(),
            logs: Vec::new(),
        })
    }

    pub fn poll_screenshot_events(&mut self, ctx: &egui::Context) {
        let Some((path, requested_at)) = self.pending_screenshot.clone() else {
            return;
        };

        let captured = ctx.input(|i| {
            i.raw.events.iter().find_map(|ev| match ev {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });

        if let Some(color_img) = captured {
            if let Some(parent) = Path::new(&path).parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = fs::create_dir_all(parent);
            }
            let width = color_img.width() as u32;
            let height = color_img.height() as u32;
            let save_res = image::save_buffer(
                &path,
                color_img.as_raw(),
                width,
                height,
                image::ColorType::Rgba8,
            );
            let detail = match save_res {
                Ok(()) => {
                    self.screenshots_saved.push(path.clone());
                    format!("saved PNG {path} ({width}x{height})")
                }
                Err(err) => format!("failed to save PNG {path}: {err}"),
            };
            if let Some(last) = self.logs.last_mut() {
                last.detail = detail;
            }
            self.pending_screenshot = None;
            self.next_ready = Instant::now() + Duration::from_millis(120);
        } else if requested_at.elapsed() > Duration::from_secs(4) {
            if let Some(last) = self.logs.last_mut() {
                last.detail = format!("screenshot timed out for {path}");
            }
            self.pending_screenshot = None;
            self.next_ready = Instant::now() + Duration::from_millis(100);
        } else {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    pub fn next_due_step(&mut self, ctx: &egui::Context) -> Option<GuiScriptStep> {
        if self.pending_screenshot.is_some() {
            return None;
        }
        let now = Instant::now();
        if now < self.next_ready {
            ctx.request_repaint_after(self.next_ready.saturating_duration_since(now));
            return None;
        }
        let step = self.queue.pop_front()?;
        self.step_counter += 1;
        // Pequeño respiro entre pasos para que el worker y egui procesen cada estado
        self.next_ready = now + Duration::from_millis(180);
        ctx.request_repaint_after(Duration::from_millis(180));
        Some(step)
    }

    pub fn delay_next(&mut self, ms: u64, ctx: &egui::Context) {
        let dur = Duration::from_millis(ms);
        self.next_ready = Instant::now() + dur;
        ctx.request_repaint_after(dur);
    }

    pub fn request_screenshot(&mut self, path: String, ctx: &egui::Context) {
        self.pending_screenshot = Some((path, Instant::now()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        ctx.request_repaint_after(Duration::from_millis(30));
    }

    pub fn push_log(
        &mut self,
        op: &str,
        url: &str,
        textures_loaded: usize,
        images_failed: usize,
        detail: String,
    ) {
        self.logs.push(QaStepLog {
            step: self.step_counter,
            op: op.to_string(),
            url: url.to_string(),
            textures_loaded,
            images_failed,
            detail,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gui_script_json_steps() {
        let json = r#"[
            {"op": "wait_ms", "ms": 300},
            {"op": "navigate", "target": "http://127.0.0.1:8080/"},
            {"op": "focus_and_type", "text": "rust browser"},
            {"op": "press_enter"},
            {"op": "set_view", "view": "compare"},
            {"op": "screenshot", "path": "target/qa_test.png"},
            {"op": "quit", "report_path": "target/qa_report.json"}
        ]"#;
        let runner = GuiScriptRunner::from_json(json).expect("valid script");
        assert_eq!(runner.queue.len(), 7);
    }
}
