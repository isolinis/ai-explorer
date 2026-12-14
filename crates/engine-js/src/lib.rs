mod bindings;

use anyhow::{Result, anyhow};
use bindings::{HostState, clear_host_state, install_host_state, register_host_bridge, with_host, with_host_mut};
use boa_engine::{Context, JsObject, JsString, JsValue, Source, js_string};
use engine_parser::{DomDocument, DomNodeId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use url::{Origin, Url};

const BOOTSTRAP_JS: &str = include_str!("bootstrap.js");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsPolicy {
    pub enabled: bool,
    pub allow_external_scripts: bool,
    pub allow_network_fetch: bool,
    pub max_loop_iterations: u64,
    pub max_recursion_depth: usize,
    pub max_execution_ms: u64,
    pub max_timer_steps: usize,
}

impl JsPolicy {
    /// Política por defecto para navegación interactiva: JS activo en sandbox con límites estrictos
    /// de bucles/recursión/tiempo y `fetch()` restringido estrictamente al mismo origen.
    pub fn sandboxed_default() -> Self {
        Self {
            enabled: true,
            allow_external_scripts: true,
            allow_network_fetch: true,
            max_loop_iterations: 100_000,
            max_recursion_depth: 64,
            max_execution_ms: 1_500,
            max_timer_steps: 32,
        }
    }

    /// Política totalmente desactivada (usada automáticamente en Compare READ_ONLY).
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            allow_external_scripts: false,
            allow_network_fetch: false,
            ..Self::sandboxed_default()
        }
    }

    /// JS local permitido pero sin acceso a red (`fetch`/`XHR`/`sendBeacon` bloqueados en núcleo).
    /// Usada automáticamente durante Autofill burocrático con la Bóveda Local.
    pub fn no_network() -> Self {
        Self {
            enabled: true,
            allow_external_scripts: true,
            allow_network_fetch: false,
            ..Self::sandboxed_default()
        }
    }
}

impl Default for JsPolicy {
    fn default() -> Self {
        Self::sandboxed_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsConsoleLevel {
    Log,
    Info,
    Warn,
    Error,
    PolicyBlocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsConsoleEntry {
    pub level: JsConsoleLevel,
    pub message: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsNetworkDenial {
    pub url: String,
    pub method: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsTurnReport {
    pub scripts_executed: usize,
    pub events_dispatched: usize,
    pub timers_fired: usize,
    pub dom_mutated: bool,
    pub console_entries: Vec<JsConsoleEntry>,
    pub errors: Vec<String>,
    pub pending_navigation: Option<String>,
    pub network_denials: Vec<JsNetworkDenial>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsFetchRequest {
    pub url: String,
    pub method: String,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsFetchResponse {
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub body: String,
}

pub trait JsNetworkFetcher: Send + Sync + 'static {
    fn fetch(&self, req: JsFetchRequest) -> Result<JsFetchResponse>;
}

enum JsCmd {
    RunInitialScripts {
        external_scripts: HashMap<String, String>,
        reply: Sender<JsTurnReport>,
    },
    DispatchClick {
        dom_id: DomNodeId,
        reply: Sender<(bool, JsTurnReport)>,
    },
    DispatchInput {
        dom_id: DomNodeId,
        value: String,
        reply: Sender<JsTurnReport>,
    },
    DispatchSubmit {
        form_dom_id: DomNodeId,
        reply: Sender<(bool, JsTurnReport)>,
    },
    EvalConsole {
        code: String,
        reply: Sender<(Result<String, String>, JsTurnReport)>,
    },
    SetPolicy {
        policy: JsPolicy,
        reply: Sender<()>,
    },
    SnapshotDom {
        reply: Sender<DomDocument>,
    },
    ConsoleLog {
        reply: Sender<Vec<JsConsoleEntry>>,
    },
}

struct BootstrapHandles {
    dispatch_event: JsObject,
    set_ready_state: JsObject,
    drain_timers: JsObject,
}

/// Motor JavaScript aislado en hilo OS propio (100% `Send`), respaldado por `boa_engine v0.22`
/// con `RuntimeLimits` estrictos + timeout de pared por turno.
pub struct JsRuntime {
    tx: Option<Sender<JsCmd>>,
    handle: Option<JoinHandle<()>>,
    timeout: Duration,
}

impl fmt::Debug for JsRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsRuntime")
            .field("active", &self.tx.is_some())
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Drop for JsRuntime {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl JsRuntime {
    pub fn new(
        doc: DomDocument,
        url: String,
        origin: String,
        viewport: (f32, f32),
        policy: JsPolicy,
        fetcher: Option<Arc<dyn JsNetworkFetcher>>,
    ) -> Result<Self> {
        let timeout = Duration::from_millis(policy.max_execution_ms.max(200));
        let (cmd_tx, cmd_rx) = mpsc::channel::<JsCmd>();
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();

        let handle = thread::Builder::new()
            .name("ai-explorer-js".to_string())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                run_js_worker(doc, url, origin, viewport, policy, fetcher, cmd_rx, init_tx);
            })
            .map_err(|e| anyhow!("failed to spawn JS worker thread: {e}"))?;

        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                tx: Some(cmd_tx),
                handle: Some(handle),
                timeout,
            }),
            Ok(Err(err)) => {
                drop(cmd_tx);
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                drop(cmd_tx);
                Err(anyhow!("JS runtime initialization timed out"))
            }
        }
    }

    pub fn run_initial_scripts(
        &mut self,
        external_scripts: HashMap<String, String>,
    ) -> JsTurnReport {
        let Some(tx) = &self.tx else {
            return JsTurnReport::default();
        };
        let (reply, rx) = mpsc::channel();
        if tx
            .send(JsCmd::RunInitialScripts {
                external_scripts,
                reply,
            })
            .is_err()
        {
            return JsTurnReport::default();
        }
        match rx.recv_timeout(self.timeout.saturating_mul(2)) {
            Ok(report) => report,
            Err(_) => timeout_report("Initial script execution timed out"),
        }
    }

    pub fn dispatch_click(&mut self, dom_id: DomNodeId) -> (bool, JsTurnReport) {
        let Some(tx) = &self.tx else {
            return (false, JsTurnReport::default());
        };
        let (reply, rx) = mpsc::channel();
        if tx.send(JsCmd::DispatchClick { dom_id, reply }).is_err() {
            return (false, JsTurnReport::default());
        }
        match rx.recv_timeout(self.timeout) {
            Ok(pair) => pair,
            Err(_) => (false, timeout_report("Click event handler timed out")),
        }
    }

    pub fn dispatch_input(&mut self, dom_id: DomNodeId, value: String) -> JsTurnReport {
        let Some(tx) = &self.tx else {
            return JsTurnReport::default();
        };
        let (reply, rx) = mpsc::channel();
        if tx
            .send(JsCmd::DispatchInput {
                dom_id,
                value,
                reply,
            })
            .is_err()
        {
            return JsTurnReport::default();
        }
        match rx.recv_timeout(self.timeout) {
            Ok(report) => report,
            Err(_) => timeout_report("Input event handler timed out"),
        }
    }

    pub fn dispatch_submit(&mut self, form_dom_id: DomNodeId) -> (bool, JsTurnReport) {
        let Some(tx) = &self.tx else {
            return (false, JsTurnReport::default());
        };
        let (reply, rx) = mpsc::channel();
        if tx
            .send(JsCmd::DispatchSubmit {
                form_dom_id,
                reply,
            })
            .is_err()
        {
            return (false, JsTurnReport::default());
        }
        match rx.recv_timeout(self.timeout) {
            Ok(pair) => pair,
            Err(_) => (false, timeout_report("Submit event handler timed out")),
        }
    }

    pub fn eval_console(&mut self, code: &str) -> (Result<String, String>, JsTurnReport) {
        let Some(tx) = &self.tx else {
            return (
                Err("JS runtime is not active".to_string()),
                JsTurnReport::default(),
            );
        };
        let (reply, rx) = mpsc::channel();
        if tx
            .send(JsCmd::EvalConsole {
                code: code.to_string(),
                reply,
            })
            .is_err()
        {
            return (
                Err("JS runtime channel closed".to_string()),
                JsTurnReport::default(),
            );
        }
        match rx.recv_timeout(self.timeout) {
            Ok(res) => res,
            Err(_) => (
                Err("Console eval timed out".to_string()),
                timeout_report("Console eval timed out"),
            ),
        }
    }

    pub fn set_policy(&mut self, policy: JsPolicy) {
        self.timeout = Duration::from_millis(policy.max_execution_ms.max(200));
        let Some(tx) = &self.tx else {
            return;
        };
        let (reply, rx) = mpsc::channel();
        if tx.send(JsCmd::SetPolicy { policy, reply }).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(1));
        }
    }

    pub fn snapshot_dom(&self) -> Option<DomDocument> {
        let tx = self.tx.as_ref()?;
        let (reply, rx) = mpsc::channel();
        tx.send(JsCmd::SnapshotDom { reply }).ok()?;
        rx.recv_timeout(Duration::from_secs(2)).ok()
    }

    pub fn console_log(&self) -> Vec<JsConsoleEntry> {
        let Some(tx) = &self.tx else {
            return Vec::new();
        };
        let (reply, rx) = mpsc::channel();
        if tx.send(JsCmd::ConsoleLog { reply }).is_err() {
            return Vec::new();
        }
        rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
    }
}

fn timeout_report(msg: &str) -> JsTurnReport {
    JsTurnReport {
        errors: vec![msg.to_string()],
        console_entries: vec![JsConsoleEntry {
            level: JsConsoleLevel::Error,
            message: msg.to_string(),
            source: "runtime-limit".to_string(),
        }],
        ..JsTurnReport::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_js_worker(
    doc: DomDocument,
    url: String,
    origin: String,
    viewport: (f32, f32),
    policy: JsPolicy,
    fetcher: Option<Arc<dyn JsNetworkFetcher>>,
    cmd_rx: Receiver<JsCmd>,
    init_tx: Sender<Result<()>>,
) {
    install_host_state(HostState {
        doc,
        url,
        origin,
        viewport,
        policy: policy.clone(),
        fetcher,
        dom_mutated_in_turn: false,
        pending_navigation: None,
        console: Vec::new(),
        turn_console: Vec::new(),
        turn_network_denials: Vec::new(),
    });

    let mut ctx = Context::default();
    let handles = match bootstrap_context(&mut ctx, &policy) {
        Ok(h) => {
            let _ = init_tx.send(Ok(()));
            h
        }
        Err(err) => {
            let _ = init_tx.send(Err(err));
            clear_host_state();
            return;
        }
    };

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            JsCmd::RunInitialScripts {
                external_scripts,
                reply,
            } => {
                let report = handle_initial_scripts(&mut ctx, &handles, &external_scripts);
                let _ = reply.send(report);
            }
            JsCmd::DispatchClick { dom_id, reply } => {
                let res = handle_dispatch_event(&mut ctx, &handles, dom_id.0 as i64, "click", true, true);
                let _ = reply.send(res);
            }
            JsCmd::DispatchInput {
                dom_id,
                value,
                reply,
            } => {
                with_host_mut(|h| {
                    h.begin_turn();
                    h.doc.set_input_value(dom_id, &value, false);
                });
                let mut errors = Vec::new();
                if let Err(e) = call_dispatch(&mut ctx, &handles, dom_id.0 as i64, "input", true, false) {
                    errors.push(e);
                }
                if let Err(e) = call_dispatch(&mut ctx, &handles, dom_id.0 as i64, "change", true, false) {
                    errors.push(e);
                }
                let _ = ctx.run_jobs();
                let timers = drain_timers_bounded(&mut ctx, &handles);
                let _ = ctx.run_jobs();
                let report = finish_turn(0, 2, timers, errors);
                let _ = reply.send(report);
            }
            JsCmd::DispatchSubmit {
                form_dom_id,
                reply,
            } => {
                let res = handle_dispatch_event(
                    &mut ctx,
                    &handles,
                    form_dom_id.0 as i64,
                    "submit",
                    true,
                    true,
                );
                let _ = reply.send(res);
            }
            JsCmd::EvalConsole { code, reply } => {
                with_host_mut(HostState::begin_turn);
                apply_runtime_limits(&mut ctx);
                let mut errors = Vec::new();
                let eval_result = match ctx.eval(Source::from_bytes(code.as_bytes())) {
                    Ok(val) => {
                        let _ = ctx.run_jobs();
                        let s = val
                            .to_string(&mut ctx)
                            .map(|js| js.to_std_string_escaped())
                            .unwrap_or_else(|_| "<unprintable>".to_string());
                        with_host_mut(|h| h.push_console(JsConsoleLevel::Info, format!("=> {s}"), "eval"));
                        Ok(s)
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        errors.push(msg.clone());
                        with_host_mut(|h| h.push_console(JsConsoleLevel::Error, msg.clone(), "eval"));
                        Err(msg)
                    }
                };
                let timers = drain_timers_bounded(&mut ctx, &handles);
                let _ = ctx.run_jobs();
                let report = finish_turn(1, 0, timers, errors);
                let _ = reply.send((eval_result, report));
            }
            JsCmd::SetPolicy { policy, reply } => {
                with_host_mut(|h| h.policy = policy);
                apply_runtime_limits(&mut ctx);
                let _ = reply.send(());
            }
            JsCmd::SnapshotDom { reply } => {
                let dom = with_host(|h| h.doc.clone());
                let _ = reply.send(dom);
            }
            JsCmd::ConsoleLog { reply } => {
                let log = with_host(|h| h.console.clone());
                let _ = reply.send(log);
            }
        }
    }

    clear_host_state();
}

fn bootstrap_context(ctx: &mut Context, policy: &JsPolicy) -> Result<BootstrapHandles> {
    register_host_bridge(ctx).map_err(|e| anyhow!("failed to register JS host bridge: {e}"))?;
    let res = ctx
        .eval(Source::from_bytes(BOOTSTRAP_JS.as_bytes()))
        .map_err(|e| anyhow!("failed to evaluate JS bootstrap: {e}"))?;
    let obj = res
        .as_object()
        .ok_or_else(|| anyhow!("JS bootstrap did not return handles object"))?;

    let dispatch_event = obj
        .get(js_string!("dispatchEvent"), ctx)
        .map_err(|e| anyhow!("{e}"))?
        .as_object()
        .ok_or_else(|| anyhow!("missing dispatchEvent handle"))?
        .clone();
    let set_ready_state = obj
        .get(js_string!("setReadyState"), ctx)
        .map_err(|e| anyhow!("{e}"))?
        .as_object()
        .ok_or_else(|| anyhow!("missing setReadyState handle"))?
        .clone();
    let drain_timers = obj
        .get(js_string!("drainTimers"), ctx)
        .map_err(|e| anyhow!("{e}"))?
        .as_object()
        .ok_or_else(|| anyhow!("missing drainTimers handle"))?
        .clone();

    apply_limits_to_context(ctx, policy);
    Ok(BootstrapHandles {
        dispatch_event,
        set_ready_state,
        drain_timers,
    })
}

fn apply_runtime_limits(ctx: &mut Context) {
    let policy = with_host(|h| h.policy.clone());
    apply_limits_to_context(ctx, &policy);
}

fn apply_limits_to_context(ctx: &mut Context, policy: &JsPolicy) {
    let limits = ctx.runtime_limits_mut();
    limits.set_loop_iteration_limit(policy.max_loop_iterations);
    limits.set_recursion_limit(policy.max_recursion_depth);
    limits.set_stack_size_limit(2_048);
}

fn handle_initial_scripts(
    ctx: &mut Context,
    handles: &BootstrapHandles,
    external_scripts: &HashMap<String, String>,
) -> JsTurnReport {
    with_host_mut(HostState::begin_turn);
    let (scripts, allow_ext) = with_host(|h| {
        let base_url = Url::parse(&h.url)
            .ok()
            .or_else(|| Url::parse(&h.origin).ok())
            .filter(|u| matches!(u.origin(), Origin::Tuple(_, _, _)));
        (
            h.doc.extract_scripts(base_url.as_ref()),
            h.policy.allow_external_scripts,
        )
    });

    let mut normal_code = Vec::new();
    let mut deferred_code = Vec::new();
    for desc in scripts {
        if let Some(src) = desc.src {
            if !allow_ext {
                continue;
            }
            if let Some(code) = external_scripts.get(&src) {
                if desc.defer {
                    deferred_code.push((src, code.clone()));
                } else {
                    normal_code.push((src, code.clone()));
                }
            }
        } else if let Some(inline) = desc.inline_code {
            normal_code.push(("inline-script".to_string(), inline));
        }
    }

    let mut scripts_executed = 0usize;
    let mut errors = Vec::new();

    for (label, code) in normal_code.into_iter().chain(deferred_code) {
        apply_runtime_limits(ctx);
        scripts_executed += 1;
        if let Err(err) = ctx.eval(Source::from_bytes(code.as_bytes())) {
            let msg = format!("[{label}] {err}");
            errors.push(msg.clone());
            with_host_mut(|h| h.push_console(JsConsoleLevel::Error, msg, "script"));
        }
        let _ = ctx.run_jobs();
    }

    let _ = handles
        .set_ready_state
        .call(&JsValue::undefined(), &[JsValue::from(JsString::from("interactive"))], ctx);
    let mut events_dispatched = 0usize;
    if let Err(e) = call_dispatch(ctx, handles, 0, "DOMContentLoaded", true, false) {
        errors.push(e);
    }
    events_dispatched += 1;
    let _ = ctx.run_jobs();

    let _ = handles
        .set_ready_state
        .call(&JsValue::undefined(), &[JsValue::from(JsString::from("complete"))], ctx);
    if let Err(e) = call_dispatch(ctx, handles, -1, "load", false, false) {
        errors.push(e);
    }
    events_dispatched += 1;
    let _ = ctx.run_jobs();

    let timers = drain_timers_bounded(ctx, handles);
    let _ = ctx.run_jobs();

    finish_turn(scripts_executed, events_dispatched, timers, errors)
}

fn handle_dispatch_event(
    ctx: &mut Context,
    handles: &BootstrapHandles,
    dom_id: i64,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
) -> (bool, JsTurnReport) {
    with_host_mut(HostState::begin_turn);
    let mut errors = Vec::new();
    let default_prevented = match call_dispatch(ctx, handles, dom_id, event_type, bubbles, cancelable) {
        Ok(dp) => dp,
        Err(e) => {
            errors.push(e);
            false
        }
    };
    let _ = ctx.run_jobs();
    let timers = drain_timers_bounded(ctx, handles);
    let _ = ctx.run_jobs();
    (default_prevented, finish_turn(0, 1, timers, errors))
}

fn call_dispatch(
    ctx: &mut Context,
    handles: &BootstrapHandles,
    dom_id: i64,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
) -> Result<bool, String> {
    apply_runtime_limits(ctx);
    handles
        .dispatch_event
        .call(
            &JsValue::undefined(),
            &[
                JsValue::from(dom_id as f64),
                JsValue::from(JsString::from(event_type)),
                JsValue::from(bubbles),
                JsValue::from(cancelable),
            ],
            ctx,
        )
        .map(|v| v.to_boolean())
        .map_err(|err| {
            let msg = format!("Error dispatching '{event_type}': {err}");
            with_host_mut(|h| h.push_console(JsConsoleLevel::Error, msg.clone(), "event"));
            msg
        })
}

fn drain_timers_bounded(ctx: &mut Context, handles: &BootstrapHandles) -> usize {
    let max_steps = with_host(|h| h.policy.max_timer_steps);
    if max_steps == 0 {
        return 0;
    }
    apply_runtime_limits(ctx);
    match handles.drain_timers.call(
        &JsValue::undefined(),
        &[JsValue::from(max_steps as f64)],
        ctx,
    ) {
        Ok(val) => val.to_number(ctx).unwrap_or(0.0).max(0.0) as usize,
        Err(err) => {
            with_host_mut(|h| {
                h.push_console(
                    JsConsoleLevel::Error,
                    format!("Timer drain halted: {err}"),
                    "timer",
                );
            });
            0
        }
    }
}

fn finish_turn(
    scripts_executed: usize,
    events_dispatched: usize,
    timers_fired: usize,
    errors: Vec<String>,
) -> JsTurnReport {
    with_host(|h| JsTurnReport {
        scripts_executed,
        events_dispatched,
        timers_fired,
        dom_mutated: h.dom_mutated_in_turn,
        console_entries: h.turn_console.clone(),
        errors,
        pending_navigation: h.pending_navigation.clone(),
        network_denials: h.turn_network_denials.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockFetcher;

    impl JsNetworkFetcher for MockFetcher {
        fn fetch(&self, req: JsFetchRequest) -> Result<JsFetchResponse> {
            Ok(JsFetchResponse {
                status: 200,
                status_text: "OK".to_string(),
                url: req.url,
                body: r#"{"price": 129, "currency": "EUR"}"#.to_string(),
            })
        }
    }

    #[test]
    fn executes_inline_scripts_dom_apis_events_and_timers() {
        let html = r##"
            <html>
              <body>
                <h1 id="title">Initial</h1>
                <div id="count">0</div>
                <button id="inc">Add</button>
                <a id="stay" href="/other">Stay</a>
                <script>
                  document.getElementById("title").textContent = "Hydrated";
                  let n = 0;
                  document.getElementById("inc").addEventListener("click", () => {
                    n += 1;
                    const c = document.getElementById("count");
                    c.textContent = String(n);
                    c.classList.add("updated");
                    c.style.backgroundColor = "#eef2ff";
                  });
                  document.getElementById("stay").addEventListener("click", (ev) => {
                    ev.preventDefault();
                    document.getElementById("title").textContent = "Prevented";
                  });
                  setTimeout(() => {
                    const p = document.createElement("p");
                    p.id = "delayed";
                    p.textContent = "Timer Fired";
                    document.body.appendChild(p);
                  }, 10);
                  console.log("boot ok", 42);
                </script>
              </body>
            </html>
        "##;

        let doc = DomDocument::parse_html(html, true).expect("parse");
        let inc_id = doc.get_element_by_id("inc").expect("#inc");
        let stay_id = doc.get_element_by_id("stay").expect("#stay");

        let mut rt = JsRuntime::new(
            doc,
            "https://app.example/index.html".to_string(),
            "https://app.example".to_string(),
            (1280.0, 800.0),
            JsPolicy::sandboxed_default(),
            Some(Arc::new(MockFetcher)),
        )
        .expect("spawn js runtime");

        let boot = rt.run_initial_scripts(HashMap::new());
        assert_eq!(boot.scripts_executed, 1);
        assert!(boot.dom_mutated);
        assert!(boot.timers_fired >= 1);
        assert!(boot.errors.is_empty(), "errors: {:?}", boot.errors);
        assert!(boot
            .console_entries
            .iter()
            .any(|e| e.message == "boot ok 42"));

        let snap1 = rt.snapshot_dom().expect("snapshot");
        assert_eq!(
            snap1.text_content(snap1.get_element_by_id("title").unwrap()),
            "Hydrated"
        );
        assert_eq!(
            snap1.text_content(snap1.get_element_by_id("delayed").unwrap()),
            "Timer Fired"
        );

        let (dp1, click1) = rt.dispatch_click(inc_id);
        assert!(!dp1);
        assert!(click1.dom_mutated);
        let snap2 = rt.snapshot_dom().expect("snapshot 2");
        let count_el = snap2.get_element_by_id("count").unwrap();
        assert_eq!(snap2.text_content(count_el), "1");
        assert!(snap2.class_list_contains(count_el, "updated"));
        assert_eq!(snap2.get_inline_style_prop(count_el, "background-color"), "#eef2ff");

        let (dp2, _) = rt.dispatch_click(stay_id);
        assert!(dp2, "expected preventDefault() on link");
        let snap3 = rt.snapshot_dom().expect("snapshot 3");
        assert_eq!(
            snap3.text_content(snap3.get_element_by_id("title").unwrap()),
            "Prevented"
        );
    }

    #[test]
    fn runtime_limits_halt_infinite_loop_and_policy_blocks_cross_origin_and_no_network_fetch() {
        let html = r#"
            <html>
              <body>
                <div id="out">none</div>
                <script>
                  fetch("/api/price").then(r => r.json()).then(d => {
                    document.getElementById("out").textContent = d.price + " " + d.currency;
                  });
                  fetch("https://evil.invalid/steal").catch(err => {
                    console.warn("caught-cross", String(err));
                  });
                </script>
                <script>
                  while (true) {}
                </script>
              </body>
            </html>
        "#;

        let doc = DomDocument::parse_html(html, true).expect("parse");
        let mut policy = JsPolicy::sandboxed_default();
        policy.max_loop_iterations = 5_000;

        let mut rt = JsRuntime::new(
            doc,
            "https://shop.example/item".to_string(),
            "https://shop.example".to_string(),
            (1280.0, 800.0),
            policy,
            Some(Arc::new(MockFetcher)),
        )
        .expect("runtime");

        let report = rt.run_initial_scripts(HashMap::new());
        assert_eq!(report.scripts_executed, 2);
        assert!(
            !report.errors.is_empty(),
            "infinite loop must trigger RuntimeLimit error"
        );
        assert_eq!(
            report.network_denials.len(),
            1,
            "cross-origin fetch must be blocked"
        );
        assert!(report.network_denials[0].url.contains("evil.invalid"));

        let snap = rt.snapshot_dom().expect("snap");
        assert_eq!(
            snap.text_content(snap.get_element_by_id("out").unwrap()),
            "129 EUR",
            "same-origin fetch should resolve and update DOM"
        );

        // Now tighten policy to no_network() (Autofill mode) and verify even same-origin fetch is blocked
        rt.set_policy(JsPolicy::no_network());
        let (_, turn) = rt.eval_console("fetch('/api/exfil').catch(e => String(e))");
        assert_eq!(turn.network_denials.len(), 1);
        assert!(turn.network_denials[0].url.contains("shop.example/api/exfil"));

        // Verify internal __ai_host bridge is NOT exposed to untrusted scripts
        let (res, _) = rt.eval_console("typeof globalThis.__ai_host");
        assert_eq!(res.as_deref(), Ok("undefined"));
    }

    #[test]
    fn handles_inner_html_query_selector_local_storage_url_base64_and_recursion_limit() {
        let html = r##"
            <html>
              <body>
                <div id="root"></div>
                <input id="q" type="text" value="start" />
                <script>
                  const root = document.getElementById("root");
                  root.innerHTML = '<ul class="items"><li data-k="a">Alpha</li><li data-k="b">Beta</li></ul>';
                  localStorage.setItem("token", btoa("rust-js"));
                  const u = new URL("/search?q=boa&lang=es", window.location.href);
                  const found = document.querySelector("#root > ul.items li[data-k='b']");
                  found.textContent = found.textContent + ":" + atob(localStorage.getItem("token")) + ":" + u.searchParams.get("q");
                  document.getElementById("q").addEventListener("input", (ev) => {
                    document.title = "Query:" + ev.target.value;
                  });
                </script>
              </body>
            </html>
        "##;

        let doc = DomDocument::parse_html(html, true).expect("parse");
        let input_id = doc.get_element_by_id("q").expect("#q");
        let mut policy = JsPolicy::sandboxed_default();
        policy.max_recursion_depth = 32;

        let mut rt = JsRuntime::new(
            doc,
            "https://demo.example/home".to_string(),
            "https://demo.example".to_string(),
            (1024.0, 768.0),
            policy,
            None,
        )
        .expect("runtime");

        let boot = rt.run_initial_scripts(HashMap::new());
        assert!(boot.errors.is_empty(), "unexpected errors: {:?}", boot.errors);
        let snap = rt.snapshot_dom().expect("snap");
        let b_li = snap
            .query_selector(snap.root, "li[data-k='b']")
            .expect("li[data-k='b']");
        assert_eq!(snap.text_content(b_li), "Beta:rust-js:boa");

        let inp_turn = rt.dispatch_input(input_id, "nvme".to_string());
        assert!(inp_turn.dom_mutated);
        let snap2 = rt.snapshot_dom().expect("snap2");
        assert_eq!(snap2.title(), "Query:nvme");

        // Unbounded recursion must be halted cleanly by RuntimeLimits without OS stack overflow
        let (rec_res, _) = rt.eval_console("function bomb(){ return bomb(); } bomb();");
        assert!(rec_res.is_err(), "unbounded recursion must fail cleanly");

        // Deeply nested expressions & default recursion limit must never overflow the worker thread stack
        let nested_expr = format!("{}1{}", "(".repeat(60), ")".repeat(60));
        let (nested_res, _) = rt.eval_console(&nested_expr);
        assert_eq!(nested_res.as_deref(), Ok("1"));
    }
}
