(function (host) {
  "use strict";
  try {
    delete globalThis.__ai_host;
  } catch (_) {}

  const ELEMENT_CACHE = new Map();
  const LISTENERS = new Map(); // key: nodeKey ("window" | "document" | domId) -> Map<type, Array<{fn, once}>>
  const TIMERS = new Map();
  let nextTimerId = 1;

  function formatArg(v) {
    if (v === null) return "null";
    if (v === undefined) return "undefined";
    if (typeof v === "string") return v;
    if (typeof v === "object") {
      try {
        return JSON.stringify(v);
      } catch (_) {
        return String(v);
      }
    }
    return String(v);
  }

  function makeConsoleFn(level) {
    return function (...args) {
      host.log(level, args.map(formatArg).join(" "));
    };
  }

  const consoleObj = {
    log: makeConsoleFn("log"),
    info: makeConsoleFn("info"),
    warn: makeConsoleFn("warn"),
    error: makeConsoleFn("error"),
    debug: makeConsoleFn("log"),
  };

  function getListenerBucket(key, type, create) {
    let byType = LISTENERS.get(key);
    if (!byType) {
      if (!create) return null;
      byType = new Map();
      LISTENERS.set(key, byType);
    }
    let list = byType.get(type);
    if (!list) {
      if (!create) return null;
      list = [];
      byType.set(type, list);
    }
    return list;
  }

  function addListener(key, type, fn, opts) {
    if (typeof fn !== "function") return;
    const t = String(type || "").toLowerCase();
    if (!t) return;
    const once = Boolean(opts && typeof opts === "object" && opts.once);
    const list = getListenerBucket(key, t, true);
    if (!list.some((item) => item.fn === fn)) {
      list.push({ fn, once });
    }
  }

  function removeListener(key, type, fn) {
    const t = String(type || "").toLowerCase();
    const list = getListenerBucket(key, t, false);
    if (!list) return;
    const idx = list.findIndex((item) => item.fn === fn);
    if (idx >= 0) list.splice(idx, 1);
  }

  class Event {
    constructor(type, init) {
      this.type = String(type || "");
      this.bubbles = init && init.bubbles !== undefined ? Boolean(init.bubbles) : true;
      this.cancelable = init && init.cancelable !== undefined ? Boolean(init.cancelable) : true;
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this._stopped = false;
      this._immediateStopped = false;
    }
    preventDefault() {
      if (this.cancelable) this.defaultPrevented = true;
    }
    stopPropagation() {
      this._stopped = true;
    }
    stopImmediatePropagation() {
      this._stopped = true;
      this._immediateStopped = true;
    }
  }

  class CustomEvent extends Event {
    constructor(type, init) {
      super(type, init);
      this.detail = init && init.detail !== undefined ? init.detail : null;
    }
  }

  function makeStyleProxy(domId) {
    const target = {
      setProperty(prop, val) {
        host.domStyleSet(domId, String(prop), val == null ? "" : String(val));
      },
      getPropertyValue(prop) {
        return host.domStyleGet(domId, String(prop));
      },
      removeProperty(prop) {
        return host.domStyleRemove(domId, String(prop));
      },
    };
    return new Proxy(target, {
      get(t, prop) {
        if (prop in t) return t[prop];
        if (prop === "cssText") return host.domGetAttr(domId, "style") || "";
        if (typeof prop === "symbol") return undefined;
        return host.domStyleGet(domId, String(prop));
      },
      set(t, prop, value) {
        if (prop === "cssText") {
          host.domSetAttr(domId, "style", value == null ? "" : String(value));
          return true;
        }
        if (typeof prop === "symbol") return true;
        host.domStyleSet(domId, String(prop), value == null ? "" : String(value));
        return true;
      },
    });
  }

  function kebabFromDatasetKey(key) {
    return "data-" + String(key).replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
  }

  function makeDatasetProxy(domId) {
    return new Proxy(
      {},
      {
        get(_t, prop) {
          if (typeof prop === "symbol") return undefined;
          const v = host.domGetAttr(domId, kebabFromDatasetKey(prop));
          return v === null ? undefined : v;
        },
        set(_t, prop, value) {
          if (typeof prop === "symbol") return true;
          host.domSetAttr(domId, kebabFromDatasetKey(prop), String(value));
          return true;
        },
        deleteProperty(_t, prop) {
          if (typeof prop === "symbol") return true;
          host.domRemoveAttr(domId, kebabFromDatasetKey(prop));
          return true;
        },
      }
    );
  }

  function makeClassList(domId) {
    return {
      contains(cls) {
        return Boolean(host.domClassOp(domId, "contains", String(cls)));
      },
      add(...classes) {
        for (const c of classes) {
          host.domClassOp(domId, "add", String(c));
        }
      },
      remove(...classes) {
        for (const c of classes) {
          host.domClassOp(domId, "remove", String(c));
        }
      },
      toggle(cls, force) {
        if (force === undefined) {
          return Boolean(host.domClassOp(domId, "toggle", String(cls)));
        }
        if (force) {
          host.domClassOp(domId, "add", String(cls));
          return true;
        }
        host.domClassOp(domId, "remove", String(cls));
        return false;
      },
      replace(oldCls, newCls) {
        if (host.domClassOp(domId, "contains", String(oldCls))) {
          host.domClassOp(domId, "remove", String(oldCls));
          host.domClassOp(domId, "add", String(newCls));
          return true;
        }
        return false;
      },
      toString() {
        return host.domGetAttr(domId, "class") || "";
      },
    };
  }

  class Node {
    constructor(domId) {
      this._domId = domId;
    }
    get nodeType() {
      const info = host.domNodeInfo(this._domId);
      return info ? info.nodeType : 0;
    }
    get nodeName() {
      const info = host.domNodeInfo(this._domId);
      if (!info) return "";
      if (info.nodeType === 1) return info.tag.toUpperCase();
      if (info.nodeType === 3) return "#text";
      if (info.nodeType === 8) return "#comment";
      if (info.nodeType === 9) return "#document";
      return "";
    }
    get parentNode() {
      const info = host.domNodeInfo(this._domId);
      if (!info || info.parentId == null) return null;
      return wrapNode(info.parentId);
    }
    get parentElement() {
      const p = this.parentNode;
      return p && p.nodeType === 1 ? p : null;
    }
    get childNodes() {
      return host.domChildren(this._domId, false).map(wrapNode);
    }
    get firstChild() {
      const kids = this.childNodes;
      return kids.length > 0 ? kids[0] : null;
    }
    get lastChild() {
      const kids = this.childNodes;
      return kids.length > 0 ? kids[kids.length - 1] : null;
    }
    get nextSibling() {
      const p = this.parentNode;
      if (!p) return null;
      const kids = host.domChildren(p._domId, false);
      const idx = kids.indexOf(this._domId);
      return idx >= 0 && idx + 1 < kids.length ? wrapNode(kids[idx + 1]) : null;
    }
    get previousSibling() {
      const p = this.parentNode;
      if (!p) return null;
      const kids = host.domChildren(p._domId, false);
      const idx = kids.indexOf(this._domId);
      return idx > 0 ? wrapNode(kids[idx - 1]) : null;
    }
    get textContent() {
      return host.domTextGet(this._domId);
    }
    set textContent(val) {
      host.domTextSet(this._domId, val == null ? "" : String(val));
    }
    appendChild(child) {
      if (!child) return child;
      if (child instanceof DocumentFragment) {
        const items = child._children.splice(0, child._children.length);
        for (const item of items) {
          host.domAppend(this._domId, item._domId);
        }
        return child;
      }
      if (typeof child._domId === "number") {
        host.domAppend(this._domId, child._domId);
      }
      return child;
    }
    insertBefore(newChild, refChild) {
      if (!newChild) return newChild;
      const refId = refChild && typeof refChild._domId === "number" ? refChild._domId : -1;
      if (newChild instanceof DocumentFragment) {
        const items = newChild._children.splice(0, newChild._children.length);
        for (const item of items) {
          host.domInsertBefore(this._domId, item._domId, refId);
        }
        return newChild;
      }
      if (typeof newChild._domId === "number") {
        host.domInsertBefore(this._domId, newChild._domId, refId);
      }
      return newChild;
    }
    removeChild(child) {
      if (child && typeof child._domId === "number") {
        host.domRemoveChild(this._domId, child._domId);
      }
      return child;
    }
    replaceChild(newChild, oldChild) {
      if (newChild && oldChild && typeof newChild._domId === "number" && typeof oldChild._domId === "number") {
        host.domReplaceChild(this._domId, newChild._domId, oldChild._domId);
      }
      return oldChild;
    }
    contains(other) {
      if (!other || typeof other._domId !== "number") return false;
      let cur = other;
      while (cur) {
        if (cur._domId === this._domId) return true;
        cur = cur.parentNode;
      }
      return false;
    }
    addEventListener(type, fn, opts) {
      addListener(this._domId, type, fn, opts);
    }
    removeEventListener(type, fn) {
      removeListener(this._domId, type, fn);
    }
    dispatchEvent(event) {
      return dispatchDomEvent(this._domId, event);
    }
  }

  class Element extends Node {
    constructor(domId) {
      super(domId);
      this._style = makeStyleProxy(domId);
      this._classList = makeClassList(domId);
      this._dataset = makeDatasetProxy(domId);
      this._inlineHandlers = {};
    }
    get tagName() {
      const info = host.domNodeInfo(this._domId);
      return info ? info.tag.toUpperCase() : "";
    }
    get id() {
      return host.domGetAttr(this._domId, "id") || "";
    }
    set id(v) {
      host.domSetAttr(this._domId, "id", String(v));
    }
    get className() {
      return host.domGetAttr(this._domId, "class") || "";
    }
    set className(v) {
      host.domSetAttr(this._domId, "class", String(v));
    }
    get classList() {
      return this._classList;
    }
    get style() {
      return this._style;
    }
    get dataset() {
      return this._dataset;
    }
    get children() {
      return host.domChildren(this._domId, true).map(wrapNode);
    }
    get firstElementChild() {
      const kids = this.children;
      return kids.length > 0 ? kids[0] : null;
    }
    get lastElementChild() {
      const kids = this.children;
      return kids.length > 0 ? kids[kids.length - 1] : null;
    }
    get nextElementSibling() {
      const p = this.parentElement;
      if (!p) return null;
      const kids = host.domChildren(p._domId, true);
      const idx = kids.indexOf(this._domId);
      return idx >= 0 && idx + 1 < kids.length ? wrapNode(kids[idx + 1]) : null;
    }
    get previousElementSibling() {
      const p = this.parentElement;
      if (!p) return null;
      const kids = host.domChildren(p._domId, true);
      const idx = kids.indexOf(this._domId);
      return idx > 0 ? wrapNode(kids[idx - 1]) : null;
    }
    get innerText() {
      return host.domTextGet(this._domId);
    }
    set innerText(v) {
      host.domTextSet(this._domId, v == null ? "" : String(v));
    }
    get innerHTML() {
      return host.domHtmlGet(this._domId);
    }
    set innerHTML(v) {
      host.domHtmlSet(this._domId, v == null ? "" : String(v));
    }
    get value() {
      return host.domValGet(this._domId);
    }
    set value(v) {
      host.domValSet(this._domId, v == null ? "" : String(v));
    }
    get checked() {
      return Boolean(host.domCheckedGet(this._domId));
    }
    set checked(v) {
      host.domCheckedSet(this._domId, Boolean(v));
    }
    get href() {
      return host.domGetAttr(this._domId, "href") || "";
    }
    set href(v) {
      host.domSetAttr(this._domId, "href", String(v));
    }
    get src() {
      return host.domGetAttr(this._domId, "src") || "";
    }
    set src(v) {
      host.domSetAttr(this._domId, "src", String(v));
    }
    get disabled() {
      return Boolean(host.domHasAttr(this._domId, "disabled"));
    }
    set disabled(v) {
      if (v) host.domSetAttr(this._domId, "disabled", "");
      else host.domRemoveAttr(this._domId, "disabled");
    }
    get hidden() {
      return Boolean(host.domHasAttr(this._domId, "hidden"));
    }
    set hidden(v) {
      if (v) host.domSetAttr(this._domId, "hidden", "");
      else host.domRemoveAttr(this._domId, "hidden");
    }
    getAttribute(name) {
      return host.domGetAttr(this._domId, String(name));
    }
    setAttribute(name, val) {
      host.domSetAttr(this._domId, String(name), String(val));
    }
    removeAttribute(name) {
      host.domRemoveAttr(this._domId, String(name));
    }
    hasAttribute(name) {
      return Boolean(host.domHasAttr(this._domId, String(name)));
    }
    remove() {
      host.domRemove(this._domId);
    }
    append(...items) {
      for (const item of items) {
        if (typeof item === "string") {
          this.appendChild(documentObj.createTextNode(item));
        } else if (item) {
          this.appendChild(item);
        }
      }
    }
    prepend(...items) {
      const first = this.firstChild;
      for (const item of items) {
        const node = typeof item === "string" ? documentObj.createTextNode(item) : item;
        if (node) this.insertBefore(node, first);
      }
    }
    querySelector(sel) {
      const id = host.domQs(this._domId, String(sel));
      return id >= 0 ? wrapNode(id) : null;
    }
    querySelectorAll(sel) {
      return host.domQsa(this._domId, String(sel)).map(wrapNode);
    }
    getElementsByTagName(tag) {
      return host.domByTag(this._domId, String(tag)).map(wrapNode);
    }
    getElementsByClassName(cls) {
      return host.domByClass(this._domId, String(cls)).map(wrapNode);
    }
    matches(sel) {
      return Boolean(host.domMatches(this._domId, String(sel)));
    }
    closest(sel) {
      const id = host.domClosest(this._domId, String(sel));
      return id >= 0 ? wrapNode(id) : null;
    }
    click() {
      const ev = new Event("click", { bubbles: true, cancelable: true });
      dispatchDomEvent(this._domId, ev);
    }
    focus() {}
    blur() {}
    getBoundingClientRect() {
      return { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 };
    }
  }

  for (const evName of ["click", "input", "change", "submit", "keydown", "keyup", "focus", "blur"]) {
    const prop = "on" + evName;
    Object.defineProperty(Element.prototype, prop, {
      get() {
        return this._inlineHandlers[evName] || null;
      },
      set(fn) {
        this._inlineHandlers[evName] = typeof fn === "function" ? fn : null;
      },
      configurable: true,
    });
  }

  class HTMLElement extends Element {}

  class DocumentFragment {
    constructor() {
      this._children = [];
      this.nodeType = 11;
      this.nodeName = "#document-fragment";
    }
    appendChild(node) {
      if (node) this._children.push(node);
      return node;
    }
    append(...items) {
      for (const item of items) {
        if (typeof item === "string") {
          this._children.push(documentObj.createTextNode(item));
        } else if (item) {
          this._children.push(item);
        }
      }
    }
    get childNodes() {
      return this._children.slice();
    }
  }

  function wrapNode(domId) {
    if (domId == null || domId < 0) return null;
    if (domId === 0) return documentObj;
    const cached = ELEMENT_CACHE.get(domId);
    if (cached) return cached;
    const info = host.domNodeInfo(domId);
    if (!info) return null;
    const wrapped = info.nodeType === 1 ? new HTMLElement(domId) : new Node(domId);
    ELEMENT_CACHE.set(domId, wrapped);
    return wrapped;
  }

  function invokeListeners(key, targetObj, event) {
    const type = String(event.type || "").toLowerCase();
    event.currentTarget = targetObj;

    // 1) Inline HTML attribute handler (e.g. onclick="...")
    if (typeof key === "number" && targetObj instanceof Element) {
      const attrCode = host.domGetAttr(key, "on" + type);
      if (attrCode && attrCode.trim()) {
        try {
          const compiled = new Function("event", attrCode);
          const ret = compiled.call(targetObj, event);
          if (ret === false) event.preventDefault();
        } catch (err) {
          host.log("error", "Error in on" + type + " attribute: " + String(err));
        }
      }
      if (targetObj._inlineHandlers && typeof targetObj._inlineHandlers[type] === "function") {
        try {
          const ret = targetObj._inlineHandlers[type].call(targetObj, event);
          if (ret === false) event.preventDefault();
        } catch (err) {
          host.log("error", "Error in el.on" + type + ": " + String(err));
        }
      }
    }

    // 2) Registered addEventListener callbacks
    const list = getListenerBucket(key, type, false);
    if (!list || list.length === 0) return;
    const snapshot = list.slice();
    for (const entry of snapshot) {
      if (event._immediateStopped) break;
      if (entry.once) removeListener(key, type, entry.fn);
      try {
        entry.fn.call(targetObj, event);
      } catch (err) {
        host.log("error", "Uncaught error in '" + type + "' listener: " + String(err));
      }
    }
  }

  function dispatchDomEvent(domId, event) {
    if (domId === -1) {
      event.target = windowObj;
      invokeListeners("window", windowObj, event);
      return !event.defaultPrevented;
    }
    if (domId === 0) {
      event.target = documentObj;
      invokeListeners("document", documentObj, event);
      if (event.bubbles && !event._stopped) {
        invokeListeners("window", windowObj, event);
      }
      return !event.defaultPrevented;
    }
    const target = wrapNode(domId);
    if (!target) return true;
    event.target = target;
    let curId = domId;
    while (curId > 0) {
      const curNode = wrapNode(curId);
      if (curNode) {
        invokeListeners(curId, curNode, event);
      }
      if (!event.bubbles || event._stopped) break;
      const info = host.domNodeInfo(curId);
      if (!info || info.parentId == null) break;
      curId = info.parentId;
    }
    if (event.bubbles && !event._stopped) {
      invokeListeners("document", documentObj, event);
    }
    if (event.bubbles && !event._stopped) {
      invokeListeners("window", windowObj, event);
    }
    return !event.defaultPrevented;
  }

  function makeStorage() {
    const map = new Map();
    return {
      get length() {
        return map.size;
      },
      getItem(k) {
        const key = String(k);
        return map.has(key) ? map.get(key) : null;
      },
      setItem(k, v) {
        map.set(String(k), String(v));
      },
      removeItem(k) {
        map.delete(String(k));
      },
      clear() {
        map.clear();
      },
      key(i) {
        const keys = Array.from(map.keys());
        return i >= 0 && i < keys.length ? keys[i] : null;
      },
    };
  }

  let cookieJar = new Map();

  function parseUrlParts(rawUrl) {
    const json = host.parseUrl(String(rawUrl));
    return JSON.parse(json);
  }

  class URLSearchParams {
    constructor(init) {
      this._entries = [];
      if (typeof init === "string") {
        const s = init.startsWith("?") ? init.slice(1) : init;
        if (s) {
          for (const part of s.split("&")) {
            const idx = part.indexOf("=");
            if (idx >= 0) {
              this._entries.push([
                decodeURIComponent(part.slice(0, idx).replace(/\+/g, " ")),
                decodeURIComponent(part.slice(idx + 1).replace(/\+/g, " ")),
              ]);
            } else if (part) {
              this._entries.push([decodeURIComponent(part.replace(/\+/g, " ")), ""]);
            }
          }
        }
      } else if (init && typeof init === "object") {
        for (const [k, v] of Object.entries(init)) {
          this._entries.push([String(k), String(v)]);
        }
      }
    }
    get(name) {
      const k = String(name);
      const found = this._entries.find(([ek]) => ek === k);
      return found ? found[1] : null;
    }
    getAll(name) {
      const k = String(name);
      return this._entries.filter(([ek]) => ek === k).map(([, v]) => v);
    }
    has(name) {
      return this.get(name) !== null;
    }
    set(name, val) {
      const k = String(name);
      const v = String(val);
      let replaced = false;
      this._entries = this._entries.filter(([ek]) => {
        if (ek !== k) return true;
        if (!replaced) {
          replaced = true;
          return true;
        }
        return false;
      });
      if (replaced) {
        const entry = this._entries.find(([ek]) => ek === k);
        if (entry) entry[1] = v;
      } else {
        this._entries.push([k, v]);
      }
    }
    append(name, val) {
      this._entries.push([String(name), String(val)]);
    }
    delete(name) {
      const k = String(name);
      this._entries = this._entries.filter(([ek]) => ek !== k);
    }
    toString() {
      return this._entries
        .map(([k, v]) => encodeURIComponent(k) + "=" + encodeURIComponent(v))
        .join("&");
    }
  }

  class URL {
    constructor(input, base) {
      const resolved = host.resolveUrl(String(input), base !== undefined ? String(base) : "");
      const parts = parseUrlParts(resolved);
      this.href = parts.href;
      this.origin = parts.origin;
      this.protocol = parts.protocol;
      this.host = parts.host;
      this.hostname = parts.hostname;
      this.port = parts.port;
      this.pathname = parts.pathname;
      this.search = parts.search;
      this.hash = parts.hash;
      this.searchParams = new URLSearchParams(parts.search);
    }
    toString() {
      return this.href;
    }
  }

  function makeLocationObj() {
    const info = parseUrlParts(host.pageUrl());
    return {
      get href() {
        return info.href;
      },
      set href(next) {
        host.navSet(String(next));
      },
      origin: info.origin,
      protocol: info.protocol,
      host: info.host,
      hostname: info.hostname,
      port: info.port,
      pathname: info.pathname,
      search: info.search,
      hash: info.hash,
      assign(next) {
        host.navSet(String(next));
      },
      replace(next) {
        host.navSet(String(next));
      },
      reload() {
        host.navSet(info.href);
      },
      toString() {
        return info.href;
      },
    };
  }

  const locationObj = makeLocationObj();

  const documentObj = {
    _domId: 0,
    nodeType: 9,
    nodeName: "#document",
    readyState: "loading",
    location: locationObj,
    get URL() {
      return locationObj.href;
    },
    get title() {
      return host.domTitleGet();
    },
    set title(v) {
      host.domTitleSet(String(v));
    },
    get documentElement() {
      const id = host.domDocEl();
      return id >= 0 ? wrapNode(id) : null;
    },
    get head() {
      const id = host.domHead();
      return id >= 0 ? wrapNode(id) : null;
    },
    get body() {
      const id = host.domBody();
      return id >= 0 ? wrapNode(id) : null;
    },
    get cookie() {
      return Array.from(cookieJar.entries())
        .map(([k, v]) => k + "=" + v)
        .join("; ");
    },
    set cookie(raw) {
      const first = String(raw || "").split(";")[0];
      const idx = first.indexOf("=");
      if (idx > 0) {
        cookieJar.set(first.slice(0, idx).trim(), first.slice(idx + 1).trim());
      }
    },
    getElementById(id) {
      const nid = host.domById(String(id));
      return nid >= 0 ? wrapNode(nid) : null;
    },
    querySelector(sel) {
      const nid = host.domQs(0, String(sel));
      return nid >= 0 ? wrapNode(nid) : null;
    },
    querySelectorAll(sel) {
      return host.domQsa(0, String(sel)).map(wrapNode);
    },
    getElementsByTagName(tag) {
      return host.domByTag(0, String(tag)).map(wrapNode);
    },
    getElementsByClassName(cls) {
      return host.domByClass(0, String(cls)).map(wrapNode);
    },
    createElement(tag) {
      return wrapNode(host.domCreateEl(String(tag)));
    },
    createTextNode(text) {
      return wrapNode(host.domCreateText(text == null ? "" : String(text)));
    },
    createComment(text) {
      return wrapNode(host.domCreateComment(text == null ? "" : String(text)));
    },
    createDocumentFragment() {
      return new DocumentFragment();
    },
    addEventListener(type, fn, opts) {
      addListener("document", type, fn, opts);
    },
    removeEventListener(type, fn) {
      removeListener("document", type, fn);
    },
    dispatchEvent(event) {
      return dispatchDomEvent(0, event);
    },
  };

  function scheduleTimer(fn, delay, args) {
    const id = nextTimerId++;
    const callback = typeof fn === "function" ? fn : new Function(String(fn));
    TIMERS.set(id, {
      fn: callback,
      delay: Math.max(0, Number(delay) || 0),
      args: args || [],
    });
    return id;
  }

  function clearTimer(id) {
    TIMERS.delete(Number(id));
  }

  function drainTimers(maxSteps) {
    let fired = 0;
    const limit = Math.max(0, Number(maxSteps) || 0);
    while (fired < limit && TIMERS.size > 0) {
      // Ejecutar primero timers cortos/inmediatos (<= 1500ms) en orden de registro
      let pickedId = null;
      for (const [tid, entry] of TIMERS.entries()) {
        if (entry.delay <= 1500) {
          pickedId = tid;
          break;
        }
      }
      if (pickedId === null) break;
      const entry = TIMERS.get(pickedId);
      TIMERS.delete(pickedId);
      fired++;
      try {
        entry.fn.apply(windowObj, entry.args);
      } catch (err) {
        host.log("error", "Uncaught timer error: " + String(err));
      }
    }
    return fired;
  }

  function fetchFn(resource, init) {
    const url = typeof resource === "string" ? resource : String(resource && resource.url ? resource.url : resource);
    const method = init && init.method ? String(init.method).toUpperCase() : "GET";
    const body = init && init.body != null ? String(init.body) : "";
    try {
      const rawJson = host.fetchSync(url, method, body);
      const res = JSON.parse(rawJson);
      const responseObj = {
        ok: Boolean(res.ok),
        status: Number(res.status),
        statusText: String(res.statusText || ""),
        url: String(res.url || url),
        text() {
          return Promise.resolve(String(res.body || ""));
        },
        json() {
          try {
            return Promise.resolve(JSON.parse(String(res.body || "null")));
          } catch (e) {
            return Promise.reject(e);
          }
        },
      };
      return Promise.resolve(responseObj);
    } catch (err) {
      return Promise.reject(err);
    }
  }

  class XMLHttpRequest {
    constructor() {
      this.readyState = 0;
      this.status = 0;
      this.statusText = "";
      this.responseText = "";
      this.response = "";
      this.onload = null;
      this.onerror = null;
      this.onreadystatechange = null;
      this._method = "GET";
      this._url = "";
    }
    open(method, url) {
      this._method = String(method || "GET").toUpperCase();
      this._url = String(url || "");
      this.readyState = 1;
    }
    setRequestHeader() {}
    send(body) {
      try {
        const res = JSON.parse(host.fetchSync(this._url, this._method, body == null ? "" : String(body)));
        this.status = Number(res.status);
        this.statusText = String(res.statusText || "");
        this.responseText = String(res.body || "");
        this.response = this.responseText;
        this.readyState = 4;
        if (typeof this.onreadystatechange === "function") this.onreadystatechange();
        if (typeof this.onload === "function") this.onload();
      } catch (err) {
        this.readyState = 4;
        this.status = 0;
        if (typeof this.onerror === "function") this.onerror(err);
      }
    }
  }

  const vp = host.viewport();
  const navigatorObj = {
    userAgent: "AI-Explorer/0.1 (SemanticEngine; Rust; Boa)",
    language: "es-ES",
    languages: ["es-ES", "es", "en-US"],
    cookieEnabled: true,
    onLine: true,
    sendBeacon(url, data) {
      try {
        host.fetchSync(String(url), "POST", data == null ? "" : String(data));
        return true;
      } catch (_) {
        return false;
      }
    },
  };

  const windowObj = globalThis;
  windowObj.window = windowObj;
  windowObj.self = windowObj;
  windowObj.document = documentObj;
  windowObj.console = consoleObj;
  windowObj.location = locationObj;
  windowObj.navigator = navigatorObj;
  windowObj.innerWidth = vp[0];
  windowObj.innerHeight = vp[1];
  windowObj.localStorage = makeStorage();
  windowObj.sessionStorage = makeStorage();
  windowObj.Node = Node;
  windowObj.Element = Element;
  windowObj.HTMLElement = HTMLElement;
  windowObj.DocumentFragment = DocumentFragment;
  windowObj.Event = Event;
  windowObj.CustomEvent = CustomEvent;
  windowObj.URL = URL;
  windowObj.URLSearchParams = URLSearchParams;
  windowObj.fetch = fetchFn;
  windowObj.XMLHttpRequest = XMLHttpRequest;
  windowObj.setTimeout = (fn, delay, ...args) => scheduleTimer(fn, delay, args);
  windowObj.clearTimeout = clearTimer;
  windowObj.setInterval = (fn, delay, ...args) => scheduleTimer(fn, delay, args);
  windowObj.clearInterval = clearTimer;
  windowObj.requestAnimationFrame = (fn) => scheduleTimer(fn, 16, [0]);
  windowObj.cancelAnimationFrame = clearTimer;
  windowObj.atob = (s) => host.atob(String(s));
  windowObj.btoa = (s) => host.btoa(String(s));
  windowObj.alert = (msg) => host.log("info", "[alert] " + String(msg));
  windowObj.confirm = () => false;
  windowObj.prompt = () => null;
  windowObj.addEventListener = (type, fn, opts) => addListener("window", type, fn, opts);
  windowObj.removeEventListener = (type, fn) => removeListener("window", type, fn);
  windowObj.dispatchEvent = (event) => dispatchDomEvent(-1, event);

  return {
    dispatchEvent(domId, type, bubbles, cancelable) {
      const ev = new Event(String(type), { bubbles: Boolean(bubbles), cancelable: Boolean(cancelable) });
      dispatchDomEvent(Number(domId), ev);
      return Boolean(ev.defaultPrevented);
    },
    setReadyState(state) {
      documentObj.readyState = String(state);
    },
    drainTimers,
  };
})(globalThis.__ai_host);
