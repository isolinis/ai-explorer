use crate::{
    JsConsoleEntry, JsConsoleLevel, JsFetchRequest, JsNetworkDenial, JsNetworkFetcher, JsPolicy,
};
use base64::Engine;
use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsArgs, JsError, JsResult, JsString, JsValue, NativeFunction, js_string};
use engine_net::extract_origin;
use engine_parser::{DomDocument, DomNodeData, DomNodeId};
use std::cell::RefCell;
use std::sync::Arc;
use url::{Origin, Url};

const MAX_CONSOLE_ENTRIES: usize = 256;

pub(crate) struct HostState {
    pub doc: DomDocument,
    pub url: String,
    pub origin: String,
    pub viewport: (f32, f32),
    pub policy: JsPolicy,
    pub fetcher: Option<Arc<dyn JsNetworkFetcher>>,
    pub dom_mutated_in_turn: bool,
    pub pending_navigation: Option<String>,
    pub console: Vec<JsConsoleEntry>,
    pub turn_console: Vec<JsConsoleEntry>,
    pub turn_network_denials: Vec<JsNetworkDenial>,
}

impl HostState {
    pub fn push_console(&mut self, level: JsConsoleLevel, message: String, source: &str) {
        let entry = JsConsoleEntry {
            level,
            message,
            source: source.to_string(),
        };
        if self.console.len() >= MAX_CONSOLE_ENTRIES {
            self.console.remove(0);
        }
        self.console.push(entry.clone());
        self.turn_console.push(entry);
    }

    pub fn begin_turn(&mut self) {
        self.dom_mutated_in_turn = false;
        self.pending_navigation = None;
        self.turn_console.clear();
        self.turn_network_denials.clear();
    }
}

thread_local! {
    static HOST_STATE: RefCell<Option<HostState>> = const { RefCell::new(None) };
}

pub(crate) fn install_host_state(state: HostState) {
    HOST_STATE.with(|slot| {
        *slot.borrow_mut() = Some(state);
    });
}

pub(crate) fn clear_host_state() {
    HOST_STATE.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

pub(crate) fn with_host<R>(f: impl FnOnce(&HostState) -> R) -> R {
    HOST_STATE.with(|slot| {
        let borrow = slot.borrow();
        let state = borrow.as_ref().expect("JS HostState not installed");
        f(state)
    })
}

pub(crate) fn with_host_mut<R>(f: impl FnOnce(&mut HostState) -> R) -> R {
    HOST_STATE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let state = borrow.as_mut().expect("JS HostState not installed");
        f(state)
    })
}

pub(crate) fn register_host_bridge(ctx: &mut Context) -> JsResult<()> {
    let host_obj = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(host_log), js_string!("log"), 2)
        .function(
            NativeFunction::from_fn_ptr(host_page_url),
            js_string!("pageUrl"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(host_viewport),
            js_string!("viewport"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(host_parse_url),
            js_string!("parseUrl"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_resolve_url),
            js_string!("resolveUrl"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_nav_set),
            js_string!("navSet"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_doc_el),
            js_string!("domDocEl"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_head),
            js_string!("domHead"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_body),
            js_string!("domBody"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_title_get),
            js_string!("domTitleGet"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_title_set),
            js_string!("domTitleSet"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_node_info),
            js_string!("domNodeInfo"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_children),
            js_string!("domChildren"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_create_el),
            js_string!("domCreateEl"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_create_text),
            js_string!("domCreateText"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_create_comment),
            js_string!("domCreateComment"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_append),
            js_string!("domAppend"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_insert_before),
            js_string!("domInsertBefore"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_remove_child),
            js_string!("domRemoveChild"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_replace_child),
            js_string!("domReplaceChild"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_remove),
            js_string!("domRemove"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_get_attr),
            js_string!("domGetAttr"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_set_attr),
            js_string!("domSetAttr"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_remove_attr),
            js_string!("domRemoveAttr"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_has_attr),
            js_string!("domHasAttr"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_text_get),
            js_string!("domTextGet"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_text_set),
            js_string!("domTextSet"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_html_get),
            js_string!("domHtmlGet"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_html_set),
            js_string!("domHtmlSet"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_val_get),
            js_string!("domValGet"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_val_set),
            js_string!("domValSet"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_checked_get),
            js_string!("domCheckedGet"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_checked_set),
            js_string!("domCheckedSet"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_class_op),
            js_string!("domClassOp"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_style_get),
            js_string!("domStyleGet"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_style_set),
            js_string!("domStyleSet"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_style_remove),
            js_string!("domStyleRemove"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_by_id),
            js_string!("domById"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_by_tag),
            js_string!("domByTag"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_by_class),
            js_string!("domByClass"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_qs),
            js_string!("domQs"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_qsa),
            js_string!("domQsa"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_matches),
            js_string!("domMatches"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_dom_closest),
            js_string!("domClosest"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(host_fetch_sync),
            js_string!("fetchSync"),
            3,
        )
        .function(NativeFunction::from_fn_ptr(host_atob), js_string!("atob"), 1)
        .function(NativeFunction::from_fn_ptr(host_btoa), js_string!("btoa"), 1)
        .build();

    ctx.register_global_property(
        js_string!("__ai_host"),
        host_obj,
        boa_engine::property::Attribute::CONFIGURABLE | boa_engine::property::Attribute::WRITABLE,
    )?;
    Ok(())
}

fn arg_str(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args
        .get_or_undefined(idx)
        .to_string(ctx)?
        .to_std_string_escaped())
}

fn arg_dom_id(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<DomNodeId> {
    let n = args.get_or_undefined(idx).to_number(ctx)?;
    if !n.is_finite() || n < 0.0 {
        return Ok(DomNodeId(u64::MAX));
    }
    Ok(DomNodeId(n as u64))
}

fn ids_to_js_array(ids: Vec<DomNodeId>, ctx: &mut Context) -> JsValue {
    let vals: Vec<JsValue> = ids.into_iter().map(|id| JsValue::from(id.0 as f64)).collect();
    JsArray::from_iter(vals, ctx).into()
}

fn host_log(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let level_str = arg_str(args, 0, ctx)?;
    let msg = arg_str(args, 1, ctx)?;
    let level = match level_str.as_str() {
        "warn" => JsConsoleLevel::Warn,
        "error" => JsConsoleLevel::Error,
        "info" => JsConsoleLevel::Info,
        _ => JsConsoleLevel::Log,
    };
    with_host_mut(|h| h.push_console(level, msg, "console"));
    Ok(JsValue::undefined())
}

fn host_page_url(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let url = with_host(|h| h.url.clone());
    Ok(JsValue::from(JsString::from(url)))
}

fn host_viewport(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (w, h) = with_host(|host| host.viewport);
    Ok(JsArray::from_iter([JsValue::from(f64::from(w)), JsValue::from(f64::from(h))], ctx).into())
}

fn host_parse_url(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = arg_str(args, 0, ctx)?;
    let parsed = Url::parse(&raw).ok();
    let json = if let Some(u) = parsed {
        let origin = match u.origin() {
            Origin::Tuple(_, _, _) => u.origin().ascii_serialization(),
            Origin::Opaque(_) => "null".to_string(),
        };
        let host_str = match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => String::new(),
        };
        serde_json::json!({
            "href": u.as_str(),
            "origin": origin,
            "protocol": format!("{}:", u.scheme()),
            "host": host_str,
            "hostname": u.host_str().unwrap_or(""),
            "port": u.port().map(|p| p.to_string()).unwrap_or_default(),
            "pathname": u.path(),
            "search": u.query().map(|q| format!("?{q}")).unwrap_or_default(),
            "hash": u.fragment().map(|f| format!("#{f}")).unwrap_or_default(),
        })
    } else {
        serde_json::json!({
            "href": raw,
            "origin": "null",
            "protocol": "",
            "host": "",
            "hostname": "",
            "port": "",
            "pathname": raw,
            "search": "",
            "hash": "",
        })
    };
    Ok(JsValue::from(JsString::from(json.to_string())))
}

fn host_resolve_url(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = arg_str(args, 0, ctx)?;
    let explicit_base = arg_str(args, 1, ctx)?;
    let base_str = if explicit_base.trim().is_empty() {
        with_host(|h| h.url.clone())
    } else {
        explicit_base
    };
    let resolved = if let Ok(base) = Url::parse(&base_str) {
        base.join(&input)
            .map(|u| u.to_string())
            .unwrap_or(input)
    } else {
        Url::parse(&input)
            .map(|u| u.to_string())
            .unwrap_or(input)
    };
    Ok(JsValue::from(JsString::from(resolved)))
}

fn host_nav_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw = arg_str(args, 0, ctx)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(JsValue::undefined());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("vbscript:") {
        with_host_mut(|h| {
            h.push_console(
                JsConsoleLevel::PolicyBlocked,
                format!("Blocked unsafe location navigation to '{trimmed}'"),
                "security",
            );
        });
        return Ok(JsValue::undefined());
    }
    with_host_mut(|h| {
        let resolved = Url::parse(&h.url)
            .ok()
            .and_then(|base| base.join(trimmed).ok())
            .map(|u| u.to_string())
            .unwrap_or_else(|| trimmed.to_string());
        h.pending_navigation = Some(resolved);
    });
    Ok(JsValue::undefined())
}

fn opt_id_to_js(opt: Option<DomNodeId>) -> JsValue {
    match opt {
        Some(id) => JsValue::from(id.0 as f64),
        None => JsValue::from(-1),
    }
}

fn host_dom_doc_el(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(opt_id_to_js(with_host(|h| h.doc.document_element())))
}

fn host_dom_head(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(opt_id_to_js(with_host(|h| h.doc.head())))
}

fn host_dom_body(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(opt_id_to_js(with_host(|h| h.doc.body())))
}

fn host_dom_title_get(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(JsString::from(with_host(|h| h.doc.title()))))
}

fn host_dom_title_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let t = arg_str(args, 0, ctx)?;
    with_host_mut(|h| {
        h.doc.set_title(&t);
        h.dom_mutated_in_turn = true;
    });
    Ok(JsValue::undefined())
}

fn host_dom_node_info(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let info = with_host(|h| {
        let node = h.doc.get(id)?;
        let (node_type, tag) = match &node.data {
            DomNodeData::Document => (9, String::new()),
            DomNodeData::Element { tag, .. } => (1, tag.clone()),
            DomNodeData::Text(_) => (3, String::new()),
            DomNodeData::Comment(_) => (8, String::new()),
        };
        Some((node_type, tag, node.parent.map(|p| p.0)))
    });
    let Some((node_type, tag, parent_id)) = info else {
        return Ok(JsValue::null());
    };
    let parent_val = match parent_id {
        Some(p) => JsValue::from(p as f64),
        None => JsValue::null(),
    };
    let obj = ObjectInitializer::new(ctx)
        .property(
            js_string!("nodeType"),
            node_type,
            boa_engine::property::Attribute::READONLY,
        )
        .property(
            js_string!("tag"),
            JsString::from(tag),
            boa_engine::property::Attribute::READONLY,
        )
        .property(
            js_string!("parentId"),
            parent_val,
            boa_engine::property::Attribute::READONLY,
        )
        .build();
    Ok(obj.into())
}

fn host_dom_children(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let elements_only = args.get_or_undefined(1).to_boolean();
    let kids = with_host(|h| {
        let Some(node) = h.doc.get(id) else {
            return Vec::new();
        };
        node.children
            .iter()
            .copied()
            .filter(|&cid| {
                !elements_only
                    || h.doc
                        .get(cid)
                        .is_some_and(|c| matches!(c.data, DomNodeData::Element { .. }))
            })
            .collect()
    });
    Ok(ids_to_js_array(kids, ctx))
}

fn host_dom_create_el(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = arg_str(args, 0, ctx)?;
    let id = with_host_mut(|h| h.doc.create_element(&tag));
    Ok(JsValue::from(id.0 as f64))
}

fn host_dom_create_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    let id = with_host_mut(|h| h.doc.create_text_node(&text));
    Ok(JsValue::from(id.0 as f64))
}

fn host_dom_create_comment(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    let id = with_host_mut(|h| h.doc.create_comment(&text));
    Ok(JsValue::from(id.0 as f64))
}

fn host_dom_append(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_dom_id(args, 0, ctx)?;
    let child = arg_dom_id(args, 1, ctx)?;
    let ok = with_host_mut(|h| {
        let changed = h.doc.append_child(parent, child);
        if changed {
            h.dom_mutated_in_turn = true;
        }
        changed
    });
    Ok(JsValue::from(ok))
}

fn host_dom_insert_before(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_dom_id(args, 0, ctx)?;
    let child = arg_dom_id(args, 1, ctx)?;
    let ref_n = args.get_or_undefined(2).to_number(ctx)?;
    let ref_id = if ref_n.is_finite() && ref_n >= 0.0 {
        Some(DomNodeId(ref_n as u64))
    } else {
        None
    };
    let ok = with_host_mut(|h| {
        let changed = h.doc.insert_before(parent, child, ref_id);
        if changed {
            h.dom_mutated_in_turn = true;
        }
        changed
    });
    Ok(JsValue::from(ok))
}

fn host_dom_remove_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_dom_id(args, 0, ctx)?;
    let child = arg_dom_id(args, 1, ctx)?;
    let ok = with_host_mut(|h| {
        let changed = h.doc.remove_child(parent, child);
        if changed {
            h.dom_mutated_in_turn = true;
        }
        changed
    });
    Ok(JsValue::from(ok))
}

fn host_dom_replace_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_dom_id(args, 0, ctx)?;
    let new_c = arg_dom_id(args, 1, ctx)?;
    let old_c = arg_dom_id(args, 2, ctx)?;
    let ok = with_host_mut(|h| {
        let changed = h.doc.replace_child(parent, new_c, old_c);
        if changed {
            h.dom_mutated_in_turn = true;
        }
        changed
    });
    Ok(JsValue::from(ok))
}

fn host_dom_remove(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    with_host_mut(|h| {
        if h.doc.remove_node(id) {
            h.dom_mutated_in_turn = true;
        }
    });
    Ok(JsValue::undefined())
}

fn host_dom_get_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    match with_host(|h| h.doc.get_attribute(id, &name)) {
        Some(v) => Ok(JsValue::from(JsString::from(v))),
        None => Ok(JsValue::null()),
    }
}

fn host_dom_set_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let val = arg_str(args, 2, ctx)?;
    with_host_mut(|h| {
        if h.doc.set_attribute(id, &name, &val) {
            h.dom_mutated_in_turn = true;
        }
    });
    Ok(JsValue::undefined())
}

fn host_dom_remove_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    with_host_mut(|h| {
        if h.doc.remove_attribute(id, &name) {
            h.dom_mutated_in_turn = true;
        }
    });
    Ok(JsValue::undefined())
}

fn host_dom_has_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    Ok(JsValue::from(with_host(|h| h.doc.has_attribute(id, &name))))
}

fn host_dom_text_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    Ok(JsValue::from(JsString::from(with_host(|h| {
        h.doc.text_content(id)
    }))))
}

fn host_dom_text_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let text = arg_str(args, 1, ctx)?;
    with_host_mut(|h| {
        h.doc.set_text_content(id, &text);
        h.dom_mutated_in_turn = true;
    });
    Ok(JsValue::undefined())
}

fn host_dom_html_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    Ok(JsValue::from(JsString::from(with_host(|h| {
        h.doc.inner_html(id)
    }))))
}

fn host_dom_html_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let html = arg_str(args, 1, ctx)?;
    with_host_mut(|h| {
        h.doc.set_inner_html(id, &html);
        h.dom_mutated_in_turn = true;
    });
    Ok(JsValue::undefined())
}

fn host_dom_val_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    Ok(JsValue::from(JsString::from(with_host(|h| {
        h.doc.input_value(id)
    }))))
}

fn host_dom_val_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let val = arg_str(args, 1, ctx)?;
    with_host_mut(|h| {
        if h.doc.set_input_value(id, &val, true) {
            h.dom_mutated_in_turn = true;
        }
    });
    Ok(JsValue::undefined())
}

fn host_dom_checked_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    Ok(JsValue::from(with_host(|h| h.doc.input_checked(id))))
}

fn host_dom_checked_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let checked = args.get_or_undefined(1).to_boolean();
    with_host_mut(|h| {
        h.doc.set_input_checked(id, checked);
        h.dom_mutated_in_turn = true;
    });
    Ok(JsValue::undefined())
}

fn host_dom_class_op(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let op = arg_str(args, 1, ctx)?;
    let cls = arg_str(args, 2, ctx)?;
    let res = with_host_mut(|h| match op.as_str() {
        "contains" => h.doc.class_list_contains(id, &cls),
        "add" => {
            h.doc.class_list_add(id, &[cls]);
            h.dom_mutated_in_turn = true;
            true
        }
        "remove" => {
            h.doc.class_list_remove(id, &[cls]);
            h.dom_mutated_in_turn = true;
            true
        }
        "toggle" => {
            let now = h.doc.class_list_toggle(id, &cls, None);
            h.dom_mutated_in_turn = true;
            now
        }
        _ => false,
    });
    Ok(JsValue::from(res))
}

fn host_dom_style_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let prop = arg_str(args, 1, ctx)?;
    Ok(JsValue::from(JsString::from(with_host(|h| {
        h.doc.get_inline_style_prop(id, &prop)
    }))))
}

fn host_dom_style_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let prop = arg_str(args, 1, ctx)?;
    let val = arg_str(args, 2, ctx)?;
    with_host_mut(|h| {
        h.doc.set_inline_style_prop(id, &prop, &val);
        h.dom_mutated_in_turn = true;
    });
    Ok(JsValue::undefined())
}

fn host_dom_style_remove(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let prop = arg_str(args, 1, ctx)?;
    let prev = with_host_mut(|h| {
        let p = h.doc.remove_inline_style_prop(id, &prop);
        h.dom_mutated_in_turn = true;
        p
    });
    Ok(JsValue::from(JsString::from(prev)))
}

fn host_dom_by_id(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = arg_str(args, 0, ctx)?;
    Ok(opt_id_to_js(with_host(|h| h.doc.get_element_by_id(&target))))
}

fn host_dom_by_tag(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_dom_id(args, 0, ctx)?;
    let tag = arg_str(args, 1, ctx)?;
    let ids = with_host(|h| h.doc.get_elements_by_tag_name(root, &tag));
    Ok(ids_to_js_array(ids, ctx))
}

fn host_dom_by_class(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_dom_id(args, 0, ctx)?;
    let cls = arg_str(args, 1, ctx)?;
    let ids = with_host(|h| h.doc.get_elements_by_class_name(root, &cls));
    Ok(ids_to_js_array(ids, ctx))
}

fn host_dom_qs(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_dom_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    Ok(opt_id_to_js(with_host(|h| h.doc.query_selector(root, &sel))))
}

fn host_dom_qsa(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_dom_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    let ids = with_host(|h| h.doc.query_selector_all(root, &sel));
    Ok(ids_to_js_array(ids, ctx))
}

fn host_dom_matches(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    Ok(JsValue::from(with_host(|h| h.doc.matches_selector(id, &sel))))
}

fn host_dom_closest(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_dom_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    Ok(opt_id_to_js(with_host(|h| h.doc.closest(id, &sel))))
}

fn host_fetch_sync(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let raw_url = arg_str(args, 0, ctx)?;
    let method = arg_str(args, 1, ctx)?;
    let body = arg_str(args, 2, ctx)?;

    let (allowed, page_url, page_origin, fetcher) = with_host(|h| {
        (
            h.policy.allow_network_fetch,
            h.url.clone(),
            h.origin.clone(),
            h.fetcher.clone(),
        )
    });

    let resolved_url = Url::parse(&page_url)
        .ok()
        .and_then(|base| base.join(raw_url.trim()).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| raw_url.trim().to_string());

    if !allowed {
        let reason = format!(
            "Network fetch/exfiltration blocked by capability policy ({method} {resolved_url})"
        );
        with_host_mut(|h| {
            h.push_console(JsConsoleLevel::PolicyBlocked, reason.clone(), "security");
            h.turn_network_denials.push(JsNetworkDenial {
                url: resolved_url.clone(),
                method: method.clone(),
                reason: reason.clone(),
            });
        });
        return Err(JsError::from_opaque(JsValue::from(JsString::from(format!(
            "SecurityError: {reason}"
        )))));
    }

    let is_http = resolved_url.starts_with("http://") || resolved_url.starts_with("https://");
    let target_origin = extract_origin(&resolved_url);
    if !is_http || target_origin != page_origin {
        let reason = format!(
            "Cross-origin or non-HTTP fetch blocked ({method} {resolved_url}, page origin: {page_origin})"
        );
        with_host_mut(|h| {
            h.push_console(JsConsoleLevel::PolicyBlocked, reason.clone(), "security");
            h.turn_network_denials.push(JsNetworkDenial {
                url: resolved_url.clone(),
                method: method.clone(),
                reason: reason.clone(),
            });
        });
        return Err(JsError::from_opaque(JsValue::from(JsString::from(format!(
            "SecurityError: {reason}"
        )))));
    }

    let Some(net) = fetcher else {
        let reason = format!("No network fetcher configured for {method} {resolved_url}");
        with_host_mut(|h| {
            h.push_console(JsConsoleLevel::PolicyBlocked, reason.clone(), "security");
            h.turn_network_denials.push(JsNetworkDenial {
                url: resolved_url.clone(),
                method: method.clone(),
                reason: reason.clone(),
            });
        });
        return Err(JsError::from_opaque(JsValue::from(JsString::from(format!(
            "SecurityError: {reason}"
        )))));
    };

    let req = JsFetchRequest {
        url: resolved_url.clone(),
        method,
        body: (!body.is_empty()).then_some(body),
    };
    match net.fetch(req) {
        Ok(resp) => {
            let json = serde_json::json!({
                "ok": (200..300).contains(&resp.status),
                "status": resp.status,
                "statusText": resp.status_text,
                "url": resp.url,
                "body": resp.body,
            });
            Ok(JsValue::from(JsString::from(json.to_string())))
        }
        Err(err) => Err(JsError::from_opaque(JsValue::from(JsString::from(format!(
            "TypeError: fetch failed for {resolved_url}: {err}"
        ))))),
    }
}

fn host_atob(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let encoded = arg_str(args, 0, ctx)?;
    let cleaned: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned.as_bytes())
        .map_err(|e| {
            JsError::from_opaque(JsValue::from(JsString::from(format!(
                "InvalidCharacterError: {e}"
            ))))
        })?;
    let latin1: String = bytes.into_iter().map(char::from).collect();
    Ok(JsValue::from(JsString::from(latin1)))
}

fn host_btoa(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = arg_str(args, 0, ctx)?;
    let mut bytes = Vec::with_capacity(input.len());
    for ch in input.chars() {
        if (ch as u32) > 0xFF {
            return Err(JsError::from_opaque(JsValue::from(JsString::from(
                "InvalidCharacterError: btoa input contains character outside Latin1 range",
            ))));
        }
        bytes.push(ch as u8);
    }
    Ok(JsValue::from(JsString::from(
        base64::engine::general_purpose::STANDARD.encode(bytes),
    )))
}
