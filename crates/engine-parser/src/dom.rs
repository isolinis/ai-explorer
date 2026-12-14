use anyhow::Result;
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::collections::HashMap;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DomNodeId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomNodeData {
    Document,
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
        value_override: Option<String>,
        checked_override: Option<bool>,
    },
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomNode {
    pub id: DomNodeId,
    pub parent: Option<DomNodeId>,
    pub children: Vec<DomNodeId>,
    pub data: DomNodeData,
    pub js_created: bool,
    pub js_mutated: bool,
}

impl DomNode {
    pub fn tag(&self) -> Option<&str> {
        match &self.data {
            DomNodeData::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    pub fn attrs(&self) -> Option<&[(String, String)]> {
        match &self.data {
            DomNodeData::Element { attrs, .. } => Some(attrs.as_slice()),
            _ => None,
        }
    }

    pub fn get_attr(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.attrs()?
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&lower))
            .map(|(_, v)| v.as_str())
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.get_attr(name).is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptDescriptor {
    pub dom_id: DomNodeId,
    pub src: Option<String>,
    pub inline_code: Option<String>,
    pub defer: bool,
}

#[derive(Debug, Clone)]
pub struct DomDocument {
    nodes: Vec<DomNode>,
    pub root: DomNodeId,
}

impl DomDocument {
    pub fn parse_html(html: &str, scripting_enabled: bool) -> Result<Self> {
        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts {
                scripting_enabled,
                ..Default::default()
            },
            ..Default::default()
        };
        let rcdom = parse_document(RcDom::default(), opts)
            .from_utf8()
            .read_from(&mut html.as_bytes())?;

        let mut doc = Self {
            nodes: vec![DomNode {
                id: DomNodeId(0),
                parent: None,
                children: Vec::new(),
                data: DomNodeData::Document,
                js_created: false,
                js_mutated: false,
            }],
            root: DomNodeId(0),
        };
        doc.import_rcdom_children(&rcdom.document, doc.root, false);
        Ok(doc)
    }

    fn import_rcdom_children(&mut self, handle: &Handle, parent: DomNodeId, js_created: bool) {
        for child in handle.children.borrow().iter() {
            let new_data = match &child.data {
                NodeData::Text { contents } => DomNodeData::Text(contents.borrow().to_string()),
                NodeData::Comment { contents } => {
                    DomNodeData::Comment(contents.to_string())
                }
                NodeData::Element { name, attrs, .. } => {
                    let tag = name.local.as_ref().to_ascii_lowercase();
                    let attr_vec = attrs
                        .borrow()
                        .iter()
                        .map(|a| (a.name.local.as_ref().to_ascii_lowercase(), a.value.to_string()))
                        .collect();
                    DomNodeData::Element {
                        tag,
                        attrs: attr_vec,
                        value_override: None,
                        checked_override: None,
                    }
                }
                _ => continue,
            };
            let new_id = self.alloc_node(new_data, js_created);
            self.append_child_internal(parent, new_id, false);
            if matches!(child.data, NodeData::Element { .. }) {
                self.import_rcdom_children(child, new_id, js_created);
            }
        }
    }

    fn alloc_node(&mut self, data: DomNodeData, js_created: bool) -> DomNodeId {
        let id = DomNodeId(self.nodes.len() as u64);
        self.nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            data,
            js_created,
            js_mutated: js_created,
        });
        id
    }

    pub fn get(&self, id: DomNodeId) -> Option<&DomNode> {
        self.nodes.get(id.0 as usize)
    }

    pub fn get_mut(&mut self, id: DomNodeId) -> Option<&mut DomNode> {
        self.nodes.get_mut(id.0 as usize)
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn create_element(&mut self, tag: &str) -> DomNodeId {
        self.alloc_node(
            DomNodeData::Element {
                tag: tag.trim().to_ascii_lowercase(),
                attrs: Vec::new(),
                value_override: None,
                checked_override: None,
            },
            true,
        )
    }

    pub fn create_text_node(&mut self, text: &str) -> DomNodeId {
        self.alloc_node(DomNodeData::Text(text.to_string()), true)
    }

    pub fn create_comment(&mut self, text: &str) -> DomNodeId {
        self.alloc_node(DomNodeData::Comment(text.to_string()), true)
    }

    pub fn is_ancestor_of(&self, maybe_ancestor: DomNodeId, node: DomNodeId) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == maybe_ancestor {
                return true;
            }
            cur = self.get(id).and_then(|n| n.parent);
        }
        false
    }

    fn detach(&mut self, child: DomNodeId) {
        if let Some(old_parent) = self.get(child).and_then(|n| n.parent)
            && let Some(p) = self.get_mut(old_parent)
        {
            p.children.retain(|&c| c != child);
        }
        if let Some(c) = self.get_mut(child) {
            c.parent = None;
        }
    }

    fn append_child_internal(&mut self, parent: DomNodeId, child: DomNodeId, mark_mutated: bool) -> bool {
        if parent == child || self.get(parent).is_none() || self.get(child).is_none() {
            return false;
        }
        if self.is_ancestor_of(child, parent) {
            return false;
        }
        self.detach(child);
        if let Some(c) = self.get_mut(child) {
            c.parent = Some(parent);
            if mark_mutated {
                c.js_mutated = true;
            }
        }
        if let Some(p) = self.get_mut(parent) {
            p.children.push(child);
            if mark_mutated {
                p.js_mutated = true;
            }
        }
        true
    }

    pub fn append_child(&mut self, parent: DomNodeId, child: DomNodeId) -> bool {
        self.append_child_internal(parent, child, true)
    }

    pub fn insert_before(
        &mut self,
        parent: DomNodeId,
        new_child: DomNodeId,
        reference: Option<DomNodeId>,
    ) -> bool {
        let Some(ref_id) = reference else {
            return self.append_child(parent, new_child);
        };
        if parent == new_child || self.get(parent).is_none() || self.get(new_child).is_none() {
            return false;
        }
        if self.is_ancestor_of(new_child, parent) {
            return false;
        }
        self.detach(new_child);
        if let Some(c) = self.get_mut(new_child) {
            c.parent = Some(parent);
            c.js_mutated = true;
        }
        if let Some(p) = self.get_mut(parent) {
            if let Some(pos) = p.children.iter().position(|&c| c == ref_id) {
                p.children.insert(pos, new_child);
            } else {
                p.children.push(new_child);
            }
            p.js_mutated = true;
        }
        true
    }

    pub fn remove_child(&mut self, parent: DomNodeId, child: DomNodeId) -> bool {
        if self.get(child).and_then(|n| n.parent) != Some(parent) {
            return false;
        }
        self.detach(child);
        if let Some(p) = self.get_mut(parent) {
            p.js_mutated = true;
        }
        true
    }

    pub fn replace_child(
        &mut self,
        parent: DomNodeId,
        new_child: DomNodeId,
        old_child: DomNodeId,
    ) -> bool {
        if self.get(old_child).and_then(|n| n.parent) != Some(parent) {
            return false;
        }
        if self.insert_before(parent, new_child, Some(old_child)) {
            self.remove_child(parent, old_child);
            true
        } else {
            false
        }
    }

    pub fn remove_node(&mut self, node: DomNodeId) -> bool {
        let Some(parent) = self.get(node).and_then(|n| n.parent) else {
            return false;
        };
        self.remove_child(parent, node)
    }

    pub fn clear_children(&mut self, parent: DomNodeId) {
        let children = self
            .get(parent)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        for c in children {
            if let Some(child) = self.get_mut(c) {
                child.parent = None;
            }
        }
        if let Some(p) = self.get_mut(parent) {
            p.children.clear();
            p.js_mutated = true;
        }
    }

    pub fn get_attribute(&self, id: DomNodeId, name: &str) -> Option<String> {
        self.get(id)?.get_attr(name).map(ToString::to_string)
    }

    pub fn has_attribute(&self, id: DomNodeId, name: &str) -> bool {
        self.get(id).is_some_and(|n| n.has_attr(name))
    }

    pub fn set_attribute(&mut self, id: DomNodeId, name: &str, value: &str) -> bool {
        let lower = name.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return false;
        }
        let Some(node) = self.get_mut(id) else {
            return false;
        };
        let DomNodeData::Element {
            attrs,
            value_override,
            ..
        } = &mut node.data
        else {
            return false;
        };
        if let Some((_, existing)) = attrs.iter_mut().find(|(k, _)| k == &lower) {
            *existing = value.to_string();
        } else {
            attrs.push((lower.clone(), value.to_string()));
        }
        if lower == "value" && value_override.is_none() {
            *value_override = Some(value.to_string());
        }
        node.js_mutated = true;
        true
    }

    pub fn remove_attribute(&mut self, id: DomNodeId, name: &str) -> bool {
        let lower = name.trim().to_ascii_lowercase();
        let Some(node) = self.get_mut(id) else {
            return false;
        };
        let DomNodeData::Element { attrs, .. } = &mut node.data else {
            return false;
        };
        let before = attrs.len();
        attrs.retain(|(k, _)| k != &lower);
        if attrs.len() != before {
            node.js_mutated = true;
            true
        } else {
            false
        }
    }

    pub fn class_list_contains(&self, id: DomNodeId, cls: &str) -> bool {
        let target = cls.trim();
        if target.is_empty() {
            return false;
        }
        self.get_attribute(id, "class")
            .is_some_and(|raw| raw.split_whitespace().any(|c| c == target))
    }

    pub fn class_list_add(&mut self, id: DomNodeId, classes: &[String]) {
        let mut current: Vec<String> = self
            .get_attribute(id, "class")
            .unwrap_or_default()
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        let mut changed = false;
        for cls in classes {
            let c = cls.trim();
            if !c.is_empty() && !current.iter().any(|e| e == c) {
                current.push(c.to_string());
                changed = true;
            }
        }
        if changed {
            self.set_attribute(id, "class", &current.join(" "));
        }
    }

    pub fn class_list_remove(&mut self, id: DomNodeId, classes: &[String]) {
        let mut current: Vec<String> = self
            .get_attribute(id, "class")
            .unwrap_or_default()
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        let before = current.len();
        current.retain(|e| !classes.iter().any(|rm| rm.trim() == e));
        if current.len() != before {
            self.set_attribute(id, "class", &current.join(" "));
        }
    }

    pub fn class_list_toggle(&mut self, id: DomNodeId, cls: &str, force: Option<bool>) -> bool {
        let c = cls.trim();
        if c.is_empty() {
            return false;
        }
        let present = self.class_list_contains(id, c);
        let should_add = force.unwrap_or(!present);
        if should_add {
            self.class_list_add(id, &[c.to_string()]);
            true
        } else {
            self.class_list_remove(id, &[c.to_string()]);
            false
        }
    }

    pub fn get_inline_style_prop(&self, id: DomNodeId, prop: &str) -> String {
        let kebab = camel_to_kebab(prop);
        let Some(raw) = self.get_attribute(id, "style") else {
            return String::new();
        };
        let mut found = String::new();
        for decl in raw.split(';') {
            if let Some((k, v)) = decl.split_once(':')
                && k.trim().eq_ignore_ascii_case(&kebab)
            {
                found = v.trim().to_string();
            }
        }
        found
    }

    pub fn set_inline_style_prop(&mut self, id: DomNodeId, prop: &str, val: &str) {
        let kebab = camel_to_kebab(prop);
        if kebab.is_empty() {
            return;
        }
        let raw = self.get_attribute(id, "style").unwrap_or_default();
        let mut pairs: Vec<(String, String)> = Vec::new();
        for decl in raw.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let value = v.trim().to_string();
                if !key.is_empty() && !value.is_empty() {
                    if let Some((_, existing)) = pairs.iter_mut().find(|(ek, _)| ek == &key) {
                        *existing = value;
                    } else {
                        pairs.push((key, value));
                    }
                }
            }
        }
        let trimmed_val = val.trim();
        if trimmed_val.is_empty() {
            pairs.retain(|(k, _)| k != &kebab);
        } else if let Some((_, existing)) = pairs.iter_mut().find(|(k, _)| k == &kebab) {
            *existing = trimmed_val.to_string();
        } else {
            pairs.push((kebab, trimmed_val.to_string()));
        }
        let serialized = pairs
            .into_iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if serialized.is_empty() {
            self.remove_attribute(id, "style");
        } else {
            self.set_attribute(id, "style", &serialized);
        }
    }

    pub fn remove_inline_style_prop(&mut self, id: DomNodeId, prop: &str) -> String {
        let prev = self.get_inline_style_prop(id, prop);
        self.set_inline_style_prop(id, prop, "");
        prev
    }

    pub fn text_content(&self, id: DomNodeId) -> String {
        let mut out = String::new();
        self.collect_raw_text(id, &mut out);
        out
    }

    fn collect_raw_text(&self, id: DomNodeId, out: &mut String) {
        let Some(node) = self.get(id) else {
            return;
        };
        match &node.data {
            DomNodeData::Text(t) => out.push_str(t),
            DomNodeData::Document | DomNodeData::Element { .. } => {
                for &child in &node.children {
                    self.collect_raw_text(child, out);
                }
            }
            DomNodeData::Comment(_) => {}
        }
    }

    pub fn set_text_content(&mut self, id: DomNodeId, text: &str) {
        let Some(node) = self.get(id) else {
            return;
        };
        match node.data {
            DomNodeData::Text(_) => {
                if let Some(n) = self.get_mut(id) {
                    n.data = DomNodeData::Text(text.to_string());
                    n.js_mutated = true;
                }
            }
            DomNodeData::Element { .. } => {
                self.clear_children(id);
                if !text.is_empty() {
                    let txt_id = self.create_text_node(text);
                    self.append_child(id, txt_id);
                }
            }
            _ => {}
        }
    }

    pub fn inner_html(&self, id: DomNodeId) -> String {
        let Some(node) = self.get(id) else {
            return String::new();
        };
        let mut out = String::new();
        for &child in &node.children {
            self.serialize_node(child, &mut out);
        }
        out
    }

    fn serialize_node(&self, id: DomNodeId, out: &mut String) {
        let Some(node) = self.get(id) else {
            return;
        };
        match &node.data {
            DomNodeData::Text(t) => out.push_str(&escape_html_text(t)),
            DomNodeData::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            DomNodeData::Element { tag, attrs, .. } => {
                out.push('<');
                out.push_str(tag);
                for (k, v) in attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(&escape_html_attr(v));
                    out.push('"');
                }
                out.push('>');
                if !is_void_html_tag(tag) {
                    for &child in &node.children {
                        self.serialize_node(child, out);
                    }
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
            DomNodeData::Document => {
                for &child in &node.children {
                    self.serialize_node(child, out);
                }
            }
        }
    }

    pub fn set_inner_html(&mut self, id: DomNodeId, html: &str) {
        let parent_tag = match self.get(id).and_then(DomNode::tag) {
            Some(t) => t.to_string(),
            None => return,
        };
        self.clear_children(id);
        if html.is_empty() {
            return;
        }
        let parsed = self.parse_fragment_nodes(&parent_tag, html, true);
        for child_id in parsed {
            self.append_child(id, child_id);
        }
    }

    fn parse_fragment_nodes(
        &mut self,
        parent_tag: &str,
        html: &str,
        js_created: bool,
    ) -> Vec<DomNodeId> {
        let (wrapped, container_tag) = match parent_tag {
            "table" => (format!("<!DOCTYPE html><html><body><table>{html}</table></body></html>"), "table"),
            "tbody" | "thead" | "tfoot" => (
                format!("<!DOCTYPE html><html><body><table><{parent_tag}>{html}</{parent_tag}></table></body></html>"),
                parent_tag,
            ),
            "tr" => (format!("<!DOCTYPE html><html><body><table><tbody><tr>{html}</tr></tbody></table></body></html>"), "tr"),
            "select" => (format!("<!DOCTYPE html><html><body><select>{html}</select></body></html>"), "select"),
            _ => (format!("<!DOCTYPE html><html><body>{html}</body></html>"), "body"),
        };

        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts {
                scripting_enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let Ok(rcdom) = parse_document(RcDom::default(), opts)
            .from_utf8()
            .read_from(&mut wrapped.as_bytes())
        else {
            return Vec::new();
        };

        let Some(container) = find_first_rcdom_tag(&rcdom.document, container_tag) else {
            return Vec::new();
        };

        let mut created = Vec::new();
        for child in container.children.borrow().iter() {
            let new_data = match &child.data {
                NodeData::Text { contents } => DomNodeData::Text(contents.borrow().to_string()),
                NodeData::Comment { contents } => DomNodeData::Comment(contents.to_string()),
                NodeData::Element { name, attrs, .. } => {
                    let tag = name.local.as_ref().to_ascii_lowercase();
                    let attr_vec = attrs
                        .borrow()
                        .iter()
                        .map(|a| (a.name.local.as_ref().to_ascii_lowercase(), a.value.to_string()))
                        .collect();
                    DomNodeData::Element {
                        tag,
                        attrs: attr_vec,
                        value_override: None,
                        checked_override: None,
                    }
                }
                _ => continue,
            };
            let new_id = self.alloc_node(new_data, js_created);
            if matches!(child.data, NodeData::Element { .. }) {
                self.import_rcdom_children(child, new_id, js_created);
            }
            created.push(new_id);
        }
        created
    }

    pub fn input_value(&self, id: DomNodeId) -> String {
        let Some(node) = self.get(id) else {
            return String::new();
        };
        let DomNodeData::Element {
            tag,
            value_override,
            ..
        } = &node.data
        else {
            return String::new();
        };
        if let Some(val) = value_override {
            return val.clone();
        }
        match tag.as_str() {
            "textarea" => self.text_content(id),
            "select" => self
                .extract_select_selected_value(id)
                .unwrap_or_default(),
            _ => node.get_attr("value").unwrap_or_default().to_string(),
        }
    }

    pub fn set_input_value(&mut self, id: DomNodeId, value: &str, from_js: bool) -> bool {
        let Some(node) = self.get_mut(id) else {
            return false;
        };
        let DomNodeData::Element {
            value_override, ..
        } = &mut node.data
        else {
            return false;
        };
        *value_override = Some(value.to_string());
        if from_js {
            node.js_mutated = true;
        }
        true
    }

    pub fn input_checked(&self, id: DomNodeId) -> bool {
        let Some(node) = self.get(id) else {
            return false;
        };
        let DomNodeData::Element {
            checked_override, ..
        } = &node.data
        else {
            return false;
        };
        checked_override.unwrap_or_else(|| node.has_attr("checked"))
    }

    pub fn set_input_checked(&mut self, id: DomNodeId, checked: bool) {
        if let Some(node) = self.get_mut(id)
            && let DomNodeData::Element {
                checked_override, ..
            } = &mut node.data
        {
            *checked_override = Some(checked);
            node.js_mutated = true;
        }
    }

    pub fn extract_select_display_value(&self, select_id: DomNodeId) -> Option<String> {
        if let Some(node) = self.get(select_id)
            && let DomNodeData::Element {
                value_override: Some(val),
                ..
            } = &node.data
        {
            // Si JS asignó un value, intentar encontrar la <option> con ese value para mostrar su texto
            if let Some(label) = self.find_option_label_by_value(select_id, val) {
                return Some(label);
            }
            if !val.trim().is_empty() {
                return Some(val.clone());
            }
        }
        let mut first_option = None;
        let mut selected_option = None;
        self.collect_select_options(select_id, &mut first_option, &mut selected_option);
        selected_option.or(first_option)
    }

    fn extract_select_selected_value(&self, select_id: DomNodeId) -> Option<String> {
        let mut first_val = None;
        let mut selected_val = None;
        self.collect_select_option_values(select_id, &mut first_val, &mut selected_val);
        selected_val.or(first_val)
    }

    fn find_option_label_by_value(&self, parent: DomNodeId, target_val: &str) -> Option<String> {
        let children = self.get(parent)?.children.clone();
        for child_id in children {
            let node = self.get(child_id)?;
            match node.tag() {
                Some("option") => {
                    let text = self.collect_normalized_text(child_id);
                    let opt_val = node.get_attr("value").unwrap_or(&text);
                    if opt_val == target_val || text == target_val {
                        return Some(text);
                    }
                }
                Some("optgroup") => {
                    if let Some(found) = self.find_option_label_by_value(child_id, target_val) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn collect_select_options(
        &self,
        parent: DomNodeId,
        first_option: &mut Option<String>,
        selected_option: &mut Option<String>,
    ) {
        let Some(node) = self.get(parent) else {
            return;
        };
        for &child_id in &node.children {
            let Some(child) = self.get(child_id) else {
                continue;
            };
            match child.tag() {
                Some("option") => {
                    let text = self.collect_normalized_text(child_id);
                    if !text.is_empty() {
                        if first_option.is_none() {
                            *first_option = Some(text.clone());
                        }
                        if child.has_attr("selected") && selected_option.is_none() {
                            *selected_option = Some(text);
                        }
                    }
                }
                Some("optgroup") => {
                    self.collect_select_options(child_id, first_option, selected_option);
                }
                _ => {}
            }
        }
    }

    fn collect_select_option_values(
        &self,
        parent: DomNodeId,
        first_val: &mut Option<String>,
        selected_val: &mut Option<String>,
    ) {
        let Some(node) = self.get(parent) else {
            return;
        };
        for &child_id in &node.children {
            let Some(child) = self.get(child_id) else {
                continue;
            };
            match child.tag() {
                Some("option") => {
                    let text = self.collect_normalized_text(child_id);
                    let val = child
                        .get_attr("value")
                        .map(ToString::to_string)
                        .unwrap_or(text);
                    if first_val.is_none() {
                        *first_val = Some(val.clone());
                    }
                    if child.has_attr("selected") && selected_val.is_none() {
                        *selected_val = Some(val);
                    }
                }
                Some("optgroup") => {
                    self.collect_select_option_values(child_id, first_val, selected_val);
                }
                _ => {}
            }
        }
    }

    pub fn collect_normalized_text(&self, id: DomNodeId) -> String {
        let mut parts = Vec::new();
        self.collect_normalized_text_inner(id, &mut parts);
        parts.join(" ")
    }

    fn collect_normalized_text_inner(&self, id: DomNodeId, parts: &mut Vec<String>) {
        let Some(node) = self.get(id) else {
            return;
        };
        match &node.data {
            DomNodeData::Text(raw) => {
                let norm = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                if !norm.is_empty() {
                    parts.push(norm);
                }
            }
            DomNodeData::Document | DomNodeData::Element { .. } => {
                for &c in &node.children {
                    self.collect_normalized_text_inner(c, parts);
                }
            }
            DomNodeData::Comment(_) => {}
        }
    }

    pub fn document_element(&self) -> Option<DomNodeId> {
        self.find_first_tag(self.root, "html")
    }

    pub fn head(&self) -> Option<DomNodeId> {
        self.find_first_tag(self.root, "head")
    }

    pub fn body(&self) -> Option<DomNodeId> {
        self.find_first_tag(self.root, "body")
    }

    pub fn title(&self) -> String {
        self.find_first_tag(self.root, "title")
            .map(|id| self.text_content(id))
            .unwrap_or_default()
    }

    pub fn set_title(&mut self, new_title: &str) {
        if let Some(title_id) = self.find_first_tag(self.root, "title") {
            self.set_text_content(title_id, new_title);
        } else if let Some(head_id) = self.head() {
            let t = self.create_element("title");
            self.set_text_content(t, new_title);
            self.append_child(head_id, t);
        }
    }

    pub fn find_first_tag(&self, root: DomNodeId, target_tag: &str) -> Option<DomNodeId> {
        let node = self.get(root)?;
        if node.tag() == Some(target_tag) {
            return Some(root);
        }
        for &child in &node.children {
            if let Some(found) = self.find_first_tag(child, target_tag) {
                return Some(found);
            }
        }
        None
    }

    pub fn get_element_by_id(&self, target_id: &str) -> Option<DomNodeId> {
        if target_id.is_empty() {
            return None;
        }
        self.find_by_id_recursive(self.root, target_id)
    }

    fn find_by_id_recursive(&self, cur: DomNodeId, target_id: &str) -> Option<DomNodeId> {
        let node = self.get(cur)?;
        if node.get_attr("id") == Some(target_id) {
            return Some(cur);
        }
        for &child in &node.children {
            if let Some(found) = self.find_by_id_recursive(child, target_id) {
                return Some(found);
            }
        }
        None
    }

    pub fn get_elements_by_tag_name(&self, root: DomNodeId, tag: &str) -> Vec<DomNodeId> {
        let target = tag.trim().to_ascii_lowercase();
        let match_all = target == "*";
        let mut out = Vec::new();
        self.collect_descendants(root, &mut |id, node| {
            if let Some(t) = node.tag()
                && (match_all || t == target)
            {
                out.push(id);
            }
        });
        out
    }

    pub fn get_elements_by_class_name(&self, root: DomNodeId, class_names: &str) -> Vec<DomNodeId> {
        let required: Vec<&str> = class_names.split_whitespace().collect();
        if required.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.collect_descendants(root, &mut |id, node| {
            if let Some(raw_cls) = node.get_attr("class") {
                let classes: Vec<&str> = raw_cls.split_whitespace().collect();
                if required.iter().all(|req| classes.contains(req)) {
                    out.push(id);
                }
            }
        });
        out
    }

    pub fn query_selector(&self, root: DomNodeId, selector_list: &str) -> Option<DomNodeId> {
        self.query_selector_all(root, selector_list).into_iter().next()
    }

    pub fn query_selector_all(&self, root: DomNodeId, selector_list: &str) -> Vec<DomNodeId> {
        let selectors = parse_dom_selector_list(selector_list);
        if selectors.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.collect_descendants(root, &mut |id, node| {
            if matches!(node.data, DomNodeData::Element { .. })
                && selectors.iter().any(|sel| self.matches_parsed_selector(id, sel))
            {
                out.push(id);
            }
        });
        out
    }

    pub fn matches_selector(&self, id: DomNodeId, selector_list: &str) -> bool {
        let selectors = parse_dom_selector_list(selector_list);
        selectors
            .iter()
            .any(|sel| self.matches_parsed_selector(id, sel))
    }

    pub fn closest(&self, id: DomNodeId, selector_list: &str) -> Option<DomNodeId> {
        let selectors = parse_dom_selector_list(selector_list);
        if selectors.is_empty() {
            return None;
        }
        let mut cur = Some(id);
        while let Some(nid) = cur {
            if let Some(node) = self.get(nid)
                && matches!(node.data, DomNodeData::Element { .. })
                && selectors
                    .iter()
                    .any(|sel| self.matches_parsed_selector(nid, sel))
            {
                return Some(nid);
            }
            cur = self.get(nid).and_then(|n| n.parent);
        }
        None
    }

    fn collect_descendants<F: FnMut(DomNodeId, &DomNode)>(&self, root: DomNodeId, f: &mut F) {
        let Some(node) = self.get(root) else {
            return;
        };
        for &child_id in &node.children {
            if let Some(child) = self.get(child_id) {
                f(child_id, child);
                self.collect_descendants(child_id, f);
            }
        }
    }

    fn matches_parsed_selector(&self, id: DomNodeId, sel: &DomSelector) -> bool {
        let Some((last_comb, last_comp)) = sel.parts.last() else {
            return false;
        };
        let Some(node) = self.get(id) else {
            return false;
        };
        if !last_comp.matches(node) {
            return false;
        }
        self.match_selector_ancestors(&sel.parts[..sel.parts.len() - 1], *last_comb, node.parent)
    }

    fn match_selector_ancestors(
        &self,
        remaining: &[(DomCombinator, DomCompoundSelector)],
        comb_to_child: DomCombinator,
        parent: Option<DomNodeId>,
    ) -> bool {
        let Some((prev_comb, target)) = remaining.last() else {
            return true;
        };
        let rest = &remaining[..remaining.len() - 1];
        let Some(mut cur_id) = parent else {
            return false;
        };
        match comb_to_child {
            DomCombinator::Child => {
                let Some(node) = self.get(cur_id) else {
                    return false;
                };
                target.matches(node)
                    && self.match_selector_ancestors(rest, *prev_comb, node.parent)
            }
            DomCombinator::Descendant => {
                while let Some(node) = self.get(cur_id) {
                    if matches!(node.data, DomNodeData::Element { .. })
                        && target.matches(node)
                        && self.match_selector_ancestors(rest, *prev_comb, node.parent)
                    {
                        return true;
                    }
                    match node.parent {
                        Some(p) => cur_id = p,
                        None => break,
                    }
                }
                false
            }
        }
    }

    pub fn collect_inline_style_tags(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_inline_styles_inner(self.root, &mut out);
        out
    }

    fn collect_inline_styles_inner(&self, id: DomNodeId, out: &mut Vec<String>) {
        let Some(node) = self.get(id) else {
            return;
        };
        if node.tag() == Some("style") {
            let css = self.text_content(id);
            if !css.trim().is_empty() {
                out.push(css);
            }
            return;
        }
        for &child in &node.children {
            self.collect_inline_styles_inner(child, out);
        }
    }

    pub fn collect_label_for_map(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        self.collect_labels_inner(self.root, &mut out);
        out
    }

    fn collect_labels_inner(&self, id: DomNodeId, out: &mut HashMap<String, String>) {
        let Some(node) = self.get(id) else {
            return;
        };
        if node.tag() == Some("label")
            && let Some(for_attr) = node.get_attr("for")
        {
            let target = for_attr.trim();
            if !target.is_empty() {
                let text = self.collect_normalized_text(id);
                if !text.is_empty() {
                    out.entry(target.to_string()).or_insert(text);
                }
            }
        }
        for &child in &node.children {
            self.collect_labels_inner(child, out);
        }
    }

    pub fn contains_noscript(&self) -> bool {
        self.find_first_tag(self.root, "noscript").is_some()
    }

    pub fn extract_scripts(&self, base_url: Option<&Url>) -> Vec<ScriptDescriptor> {
        let mut out = Vec::new();
        self.extract_scripts_inner(self.root, base_url, &mut out);
        out
    }

    fn extract_scripts_inner(
        &self,
        id: DomNodeId,
        base_url: Option<&Url>,
        out: &mut Vec<ScriptDescriptor>,
    ) {
        let Some(node) = self.get(id) else {
            return;
        };
        if node.tag() == Some("script") {
            if let Some(script_type) = node.get_attr("type") {
                let lower = script_type.trim().to_ascii_lowercase();
                if !lower.is_empty()
                    && !matches!(
                        lower.as_str(),
                        "text/javascript"
                            | "application/javascript"
                            | "application/x-javascript"
                            | "text/ecmascript"
                            | "application/ecmascript"
                    )
                {
                    return;
                }
            }
            let defer = node.has_attr("defer");
            if let Some(raw_src) = node.get_attr("src").map(str::trim).filter(|s| !s.is_empty()) {
                let resolved = if let Some(base) = base_url
                    && let Ok(joined) = base.join(raw_src)
                {
                    joined.to_string()
                } else {
                    raw_src.to_string()
                };
                out.push(ScriptDescriptor {
                    dom_id: id,
                    src: Some(resolved),
                    inline_code: None,
                    defer,
                });
            } else {
                let code = self.text_content(id);
                if !code.trim().is_empty() {
                    out.push(ScriptDescriptor {
                        dom_id: id,
                        src: None,
                        inline_code: Some(code),
                        defer,
                    });
                }
            }
            return;
        }
        for &child in &node.children {
            self.extract_scripts_inner(child, base_url, out);
        }
    }
}

fn find_first_rcdom_tag(handle: &Handle, target: &str) -> Option<Handle> {
    if let NodeData::Element { name, .. } = &handle.data
        && name.local.as_ref().eq_ignore_ascii_case(target)
    {
        return Some(handle.clone());
    }
    for child in handle.children.borrow().iter() {
        if let Some(found) = find_first_rcdom_tag(child, target) {
            return Some(found);
        }
    }
    None
}

pub fn camel_to_kebab(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("--") {
        return trimmed.to_string();
    }
    let mut out = String::with_capacity(trimmed.len() + 4);
    for ch in trimmed.chars() {
        if ch.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_attr(s: &str) -> String {
    escape_html_text(s).replace('"', "&quot;")
}

fn is_void_html_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DomCombinator {
    Descendant,
    Child,
}

#[derive(Debug, Clone)]
enum AttrMatcher {
    Exists(String),
    Equals(String, String),
    Prefix(String, String),
    Suffix(String, String),
    Contains(String, String),
}

impl AttrMatcher {
    fn matches(&self, node: &DomNode) -> bool {
        match self {
            Self::Exists(name) => node.has_attr(name),
            Self::Equals(name, val) => node.get_attr(name) == Some(val.as_str()),
            Self::Prefix(name, val) => node
                .get_attr(name)
                .is_some_and(|v| !val.is_empty() && v.starts_with(val.as_str())),
            Self::Suffix(name, val) => node
                .get_attr(name)
                .is_some_and(|v| !val.is_empty() && v.ends_with(val.as_str())),
            Self::Contains(name, val) => node
                .get_attr(name)
                .is_some_and(|v| !val.is_empty() && v.contains(val.as_str())),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct DomCompoundSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<AttrMatcher>,
    universal: bool,
}

impl DomCompoundSelector {
    fn matches(&self, node: &DomNode) -> bool {
        let Some(node_tag) = node.tag() else {
            return false;
        };
        if let Some(tag) = &self.tag
            && node_tag != tag
        {
            return false;
        }
        if let Some(id) = &self.id
            && node.get_attr("id") != Some(id.as_str())
        {
            return false;
        }
        if !self.classes.is_empty() {
            let node_classes: Vec<&str> = node
                .get_attr("class")
                .map(|c| c.split_whitespace().collect())
                .unwrap_or_default();
            for req in &self.classes {
                if !node_classes.contains(&req.as_str()) {
                    return false;
                }
            }
        }
        for attr in &self.attrs {
            if !attr.matches(node) {
                return false;
            }
        }
        self.universal
            || self.tag.is_some()
            || self.id.is_some()
            || !self.classes.is_empty()
            || !self.attrs.is_empty()
    }
}

#[derive(Debug, Clone)]
struct DomSelector {
    parts: Vec<(DomCombinator, DomCompoundSelector)>,
}

fn parse_dom_selector_list(input: &str) -> Vec<DomSelector> {
    split_top_level(input, ',')
        .into_iter()
        .filter_map(|part| parse_single_dom_selector(&part))
        .collect()
}

fn split_top_level(input: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    for ch in input.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '[' => {
                bracket_depth += 1;
                cur.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                cur.push(ch);
            }
            c if c == sep && bracket_depth == 0 => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

fn parse_single_dom_selector(raw: &str) -> Option<DomSelector> {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;

    for ch in raw.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '[' => {
                bracket_depth += 1;
                cur.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                cur.push(ch);
            }
            '>' if bracket_depth == 0 => {
                if !cur.trim().is_empty() {
                    tokens.push(cur.trim().to_string());
                    cur.clear();
                }
                tokens.push(">".to_string());
            }
            c if c.is_whitespace() && bracket_depth == 0 => {
                if !cur.trim().is_empty() {
                    tokens.push(cur.trim().to_string());
                    cur.clear();
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        tokens.push(cur.trim().to_string());
    }

    let mut parts = Vec::new();
    let mut next_comb = DomCombinator::Descendant;
    for tok in tokens {
        if tok == ">" {
            next_comb = DomCombinator::Child;
            continue;
        }
        let comp = parse_dom_compound(&tok)?;
        parts.push((next_comb, comp));
        next_comb = DomCombinator::Descendant;
    }
    (!parts.is_empty()).then_some(DomSelector { parts })
}

fn parse_dom_compound(token: &str) -> Option<DomCompoundSelector> {
    let mut comp = DomCompoundSelector::default();
    let bytes = token.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'*' => {
                comp.universal = true;
                i += 1;
            }
            b'#' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                let ident = &token[start..i];
                if ident.is_empty() {
                    return None;
                }
                comp.id = Some(ident.to_string());
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                let ident = &token[start..i];
                if ident.is_empty() {
                    return None;
                }
                comp.classes.push(ident.to_string());
            }
            b'[' => {
                let start = i + 1;
                let mut end = start;
                let mut quote: Option<u8> = None;
                while end < bytes.len() {
                    if let Some(q) = quote {
                        if bytes[end] == q {
                            quote = None;
                        }
                    } else if bytes[end] == b'"' || bytes[end] == b'\'' {
                        quote = Some(bytes[end]);
                    } else if bytes[end] == b']' {
                        break;
                    }
                    end += 1;
                }
                if end >= bytes.len() {
                    return None;
                }
                let inner = token[start..end].trim();
                comp.attrs.push(parse_attr_matcher(inner)?);
                i = end + 1;
            }
            b':' => {
                // Ignorar pseudo-clases simples no interactivas al final del selector
                break;
            }
            _ => {
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                let ident = &token[start..i];
                if ident.is_empty() {
                    return None;
                }
                comp.tag = Some(ident.to_ascii_lowercase());
            }
        }
    }

    if comp.universal
        || comp.tag.is_some()
        || comp.id.is_some()
        || !comp.classes.is_empty()
        || !comp.attrs.is_empty()
    {
        Some(comp)
    } else {
        None
    }
}

fn parse_attr_matcher(inner: &str) -> Option<AttrMatcher> {
    if inner.is_empty() {
        return None;
    }
    if let Some((raw_k, raw_v)) = inner.split_once('=') {
        let (key, op) = if let Some(k) = raw_k.strip_suffix('^') {
            (k.trim().to_ascii_lowercase(), '^')
        } else if let Some(k) = raw_k.strip_suffix('$') {
            (k.trim().to_ascii_lowercase(), '$')
        } else if let Some(k) = raw_k.strip_suffix('*') {
            (k.trim().to_ascii_lowercase(), '*')
        } else {
            (raw_k.trim().to_ascii_lowercase(), '=')
        };
        if key.is_empty() {
            return None;
        }
        let trimmed_v = raw_v.trim();
        let val = trimmed_v
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed_v
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed_v)
            .to_string();
        Some(match op {
            '^' => AttrMatcher::Prefix(key, val),
            '$' => AttrMatcher::Suffix(key, val),
            '*' => AttrMatcher::Contains(key, val),
            _ => AttrMatcher::Equals(key, val),
        })
    } else {
        Some(AttrMatcher::Exists(inner.to_ascii_lowercase()))
    }
}
