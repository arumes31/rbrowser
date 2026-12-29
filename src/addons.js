// rBrowser add-on loader. Registered per tab with Page.addScriptToEvaluateOnNewDocument, after
// Runtime.addBinding("__rb_ext"), so it runs before any page script on every new document.
// The host fills in the three placeholders.
(() => {
  "use strict";
  const SECRET = "__RB_SECRET__";
  const EXTENSIONS = "__RB_EXTENSIONS__";
  const ORIGIN_SUFFIX = "__RB_ORIGIN_SUFFIX__";

  const G = globalThis;
  const send = G.__rb_ext;
  if (typeof send !== "function" || G.__rb_ext_in) return;
  // Pages share this world. Keep our own references to what we use, take the bridge away
  // from the page, and pin the engine's binding hook so a page can't swap it to read our
  // messages (which carry SECRET).
  try { delete G.__rb_ext; } catch (_) {}
  try {
    Object.defineProperty(G, "__obscura_binding_called", { value: G.__obscura_binding_called, writable: false, configurable: false });
  } catch (_) {}
  const stringify = JSON.stringify.bind(JSON);
  const parse = JSON.parse.bind(JSON);
  const RegExpC = RegExp;
  const FunctionC = Function;
  const freeze = Object.freeze;
  const docAdd = (type, fn) => document.addEventListener(type, fn, { once: true });

  const url = String(location.href).split("#")[0];
  const topFrame = (() => { try { return G.top === G; } catch (_) { return false; } })();

  let nextCall = 1;
  const calls = new Map();
  const listeners = new Map(); // `${extId}|${event}` -> Set(fn)

  function call(ext, api, args) {
    return new Promise((resolve, reject) => {
      const id = nextCall++;
      calls.set(id, { resolve, reject });
      send(stringify({ s: SECRET, kind: "call", id, ext, api, args: args === undefined ? [] : args }));
    });
  }

  function event(ext, name) {
    const key = ext + "|" + name;
    if (!listeners.has(key)) listeners.set(key, new Set());
    const set = listeners.get(key);
    return freeze({
      addListener: (fn) => { set.add(fn); },
      removeListener: (fn) => { set.delete(fn); },
      hasListener: (fn) => set.has(fn),
      hasListeners: () => set.size > 0,
    });
  }

  // Host -> page. Callable by the page too, but useless without SECRET.
  Object.defineProperty(G, "__rb_ext_in", {
    value: function (secret, text) {
      if (secret !== SECRET) return;
      const m = parse(text);
      if (m.re !== undefined) {
        const c = calls.get(m.re);
        if (!c) return;
        calls.delete(m.re);
        if (m.err !== undefined) c.reject(new Error(m.err)); else c.resolve(m.ok);
        return;
      }
      const set = listeners.get(m.ext + "|" + m.event);
      if (!set) {
        if (m.reply !== undefined) send(stringify({ s: SECRET, kind: "reply", reply: m.reply, ext: m.ext }));
        return;
      }
      if (m.event === "runtime.onMessage") {
        // Firefox semantics: a listener may return a promise, or call sendResponse
        // (returning true keeps the channel open).
        let answered = false;
        const respond = (value) => {
          if (answered) return;
          answered = true;
          send(stringify({ s: SECRET, kind: "reply", reply: m.reply, ext: m.ext, value }));
        };
        let waiting = false;
        for (const fn of set) {
          let r;
          try { r = fn(m.args[0], m.args[1], respond); } catch (e) { console.error(e); }
          if (r && typeof r.then === "function") { waiting = true; r.then(respond, () => respond(undefined)); }
          else if (r === true) waiting = true;
        }
        if (!waiting) respond(undefined);
        return;
      }
      for (const fn of set) { try { fn(...m.args); } catch (e) { console.error(e); } }
    },
    writable: false,
    configurable: false,
  });

  // A method that returns a promise, or calls a trailing callback (chrome.* style).
  function method(fn, lastErrorHolder) {
    return (...args) => {
      const cb = typeof args[args.length - 1] === "function" ? args.pop() : null;
      const p = fn(...args);
      if (!cb) return p;
      p.then((v) => cb(v), (e) => {
        lastErrorHolder.lastError = { message: String(e && e.message || e) };
        try { cb(); } finally { lastErrorHolder.lastError = undefined; }
      });
      return undefined;
    };
  }

  function makeApi(ext) {
    const id = ext.id;
    const base = "https://" + ext.host + ORIGIN_SUFFIX + "/";
    const runtime = {
      id,
      lastError: undefined,
      getURL: (p) => base + String(p).replace(/^\/+/, ""),
      getManifest: () => parse(stringify(ext.manifest)),
      onMessage: event(id, "runtime.onMessage"),
      onConnect: event(id, "runtime.onConnect"),
    };
    runtime.sendMessage = method((...a) => call(id, "runtime.sendMessage", [a.length > 1 && typeof a[0] === "string" ? a[1] : a[0]]), runtime);
    const area = (name) => freeze({
      get: method((keys) => call(id, "storage." + name + ".get", [keys === undefined ? null : keys]), runtime),
      set: method((items) => call(id, "storage." + name + ".set", [items]), runtime),
      remove: method((keys) => call(id, "storage." + name + ".remove", [keys]), runtime),
      clear: method(() => call(id, "storage." + name + ".clear", []), runtime),
      getBytesInUse: method(() => Promise.resolve(0), runtime),
      area: name,
    });
    const i18n = freeze({
      getMessage: (name, subs) => {
        const key = Object.keys(ext.messages).find((k) => k.toLowerCase() === String(name).toLowerCase());
        if (!key) return "";
        let text = String(ext.messages[key].message || "");
        const list = subs === undefined ? [] : Array.isArray(subs) ? subs : [subs];
        text = text.replace(/\$(\d)/g, (_, n) => list[n - 1] === undefined ? "" : String(list[n - 1]));
        const ph = ext.messages[key].placeholders || {};
        return text.replace(/\$([A-Za-z0-9_@]+)\$/g, (_, n) => {
          const p = ph[n.toLowerCase()] || ph[n];
          return p ? String(p.content || "").replace(/\$(\d)/g, (_, k) => list[k - 1] === undefined ? "" : String(list[k - 1])) : "";
        });
      },
      getUILanguage: () => navigator.language || "en-US",
      detectLanguage: method(() => Promise.resolve({ languages: [] }), runtime),
    });
    const api = {
      runtime: freeze(runtime),
      storage: freeze({ local: area("local"), sync: area("sync"), session: area("session"), onChanged: event(id, "storage.onChanged") }),
      i18n,
      extension: freeze({ getURL: runtime.getURL, inIncognitoContext: false }),
    };
    return freeze(api);
  }

  function gmApi(ext, api) {
    const values = Object.assign({}, ext.values);
    api.storage.onChanged.addListener((changes, area) => {
      if (area !== "local") return;
      for (const k of Object.keys(changes)) {
        if ("newValue" in changes[k]) values[k] = changes[k].newValue; else delete values[k];
      }
    });
    const addStyle = (css) => {
      const s = document.createElement("style");
      s.textContent = css;
      (document.head || document.documentElement).appendChild(s);
      return s;
    };
    const info = freeze({ script: freeze({ name: ext.name, version: ext.version, namespace: "" }), scriptHandler: "rBrowser", version: "1" });
    const GM_getValue = (k, d) => (Object.hasOwn(values, k) ? values[k] : d);
    const GM_setValue = (k, v) => { values[k] = v; api.storage.local.set({ [k]: v }); };
    const GM_deleteValue = (k) => { delete values[k]; api.storage.local.remove(k); };
    const GM_listValues = () => Object.keys(values);
    const GM_openInTab = (u) => { call(ext.id, "tabs.create", [{ url: String(u) }]); };
    const GM_xmlhttpRequest = (d) => {
      // shortcut: plain fetch, so cross-origin requests are subject to CORS unlike Tampermonkey.
      fetch(d.url, { method: d.method || "GET", headers: d.headers, body: d.data }).then(async (r) => {
        const text = await r.text();
        const resp = { status: r.status, statusText: r.statusText, responseText: text, response: text, finalUrl: r.url, responseHeaders: [...r.headers].map((h) => h.join(": ")).join("\r\n") };
        d.onload && d.onload(resp);
      }, (e) => d.onerror && d.onerror(e));
    };
    const GM = freeze({
      info,
      getValue: async (k, d) => GM_getValue(k, d),
      setValue: async (k, v) => GM_setValue(k, v),
      deleteValue: async (k) => GM_deleteValue(k),
      listValues: async () => GM_listValues(),
      addStyle: async (c) => addStyle(c),
      openInTab: async (u) => GM_openInTab(u),
      xmlHttpRequest: GM_xmlhttpRequest,
    });
    const refresh = (all) => { for (const k of Object.keys(values)) delete values[k]; Object.assign(values, all); };
    return { refresh, globals: { GM, GM_info: info, GM_getValue, GM_setValue, GM_deleteValue, GM_listValues, GM_addStyle: addStyle, GM_openInTab, GM_xmlhttpRequest, unsafeWindow: G } };
  }

  function whenReady(runAt, fn) {
    const state = document.readyState;
    if (runAt === "document_start") return fn();
    if (runAt === "document_end") return state === "loading" ? docAdd("DOMContentLoaded", fn) : fn();
    // document_idle
    const later = () => setTimeout(fn, 0);
    return state === "loading" ? docAdd("DOMContentLoaded", later) : later();
  }

  function addCss(css) {
    const put = () => {
      const s = document.createElement("style");
      s.textContent = css;
      (document.head || document.documentElement).appendChild(s);
    };
    document.documentElement ? put() : docAdd("DOMContentLoaded", put);
  }

  const matches = (list) => list.some((re) => { try { return new RegExpC(re).test(url); } catch (_) { return false; } });

  for (const ext of EXTENSIONS) {
    const scripts = ext.scripts.filter((s) => (topFrame || s.allFrames) && matches(s.include) && !matches(s.exclude));
    if (!scripts.length) continue;
    const api = makeApi(ext);
    const gm = ext.userscript ? gmApi(ext, api) : null;
    const names = ["browser", "chrome"].concat(gm ? Object.keys(gm.globals) : []);
    const values = [api, api].concat(gm ? Object.values(gm.globals) : []);
    for (const s of scripts) {
      if (s.css) addCss(s.css);
      if (!s.js) continue;
      let run;
      try {
        // Compiled here so a syntax error stays inside this add-on and the API objects are
        // passed as parameters, never exposed as page globals.
        run = FunctionC(...names, s.js + "\n//# sourceURL=" + (ext.userscript ? "userscript:" : "moz-extension:") + encodeURIComponent(ext.name));
      } catch (e) {
        console.error("[rBrowser] add-on " + ext.name + " failed to compile:", e);
        continue;
      }
      const start = () => { try { run.apply(G, values); } catch (e) { console.error("[rBrowser] add-on " + ext.name + ":", e); } };
      // Userscripts that run after the DOM is ready get fresh GM values first.
      if (gm && s.runAt !== "document_start") {
        whenReady(s.runAt, () => api.storage.local.get(null).then((all) => { gm.refresh(all); start(); }, start));
      } else {
        whenReady(s.runAt, start);
      }
    }
  }
})();
