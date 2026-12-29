//! Add-ons: WebExtensions (content scripts, storage, i18n) and userscripts.
//!
//! Content scripts run in the page's own JavaScript world: Obscura has no isolated worlds for
//! injected scripts. A per-tab secret keeps pages from calling the add-on bridge (see
//! `addons.js`), but a hostile page can still tamper with built-ins that content scripts use.

use crate::store;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Extension files are served from `https://<host>.ext.rbrowser.invalid/`.
pub const EXT_ORIGIN_SUFFIX: &str = ".ext.rbrowser.invalid";
const LOADER_JS: &str = include_str!("addons.js");

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    WebExtension,
    UserScript,
}

/// What `addons.json` records about an installed add-on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    /// Hostname-safe id for the extension's origin.
    pub host: String,
    pub kind: Kind,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ContentScript {
    /// JavaScript regular expressions (source text) the page URL must match / must not match.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub js: String,
    pub css: String,
    pub run_at: String,
    pub all_frames: bool,
}

#[derive(Clone, Debug)]
pub struct Addon {
    pub meta: Installed,
    pub dir: PathBuf,
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest: Value,
    pub messages: Map<String, Value>,
    pub scripts: Vec<ContentScript>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Addons {
    /// `<profile>/extensions`; `None` keeps everything in memory (tests).
    root: Option<PathBuf>,
    pub list: Vec<Addon>,
    /// (add-on id, `storage` area) -> its data.
    storage: HashMap<(String, String), Map<String, Value>>,
    /// Bumped on every change, so tabs know when to re-register their loader.
    pub generation: u64,
}

impl Addons {
    pub fn open(profile: Option<&Path>) -> Self {
        let root = profile.map(|p| p.join("extensions"));
        let mut addons = Self { root, ..Default::default() };
        let installed: Vec<Installed> = addons.root.as_ref().map(|r| store::load(&r.join("addons.json"))).unwrap_or_default();
        for meta in installed {
            let dir = addons.dir_for(&meta.host);
            addons.list.push(load_addon(meta, dir));
        }
        addons
    }

    fn dir_for(&self, host: &str) -> PathBuf {
        self.root.clone().unwrap_or_else(std::env::temp_dir).join(host)
    }

    fn save_list(&self) -> Result<(), String> {
        let Some(root) = &self.root else { return Ok(()) };
        let metas: Vec<&Installed> = self.list.iter().map(|a| &a.meta).collect();
        store::save(&root.join("addons.json"), &metas).map_err(|e| format!("Could not save add-on list: {e}"))
    }

    /// Installs an unpacked extension folder, an `.xpi`/`.zip`, or a `.user.js` file.
    /// Reinstalling the same id replaces it and keeps its storage.
    pub fn install(&mut self, source: &Path) -> Result<String, String> {
        let staging = self.dir_for(&format!("_staging-{}", uuid::Uuid::new_v4().simple()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let result = self.install_into(source, &staging);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    fn install_into(&mut self, source: &Path, staging: &Path) -> Result<String, String> {
        let name = source.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
        let kind = if source.is_dir() {
            read_manifest(source)?; // before copying what may be a whole drive
            copy_dir(source, staging).map_err(|e| format!("Could not copy {}: {e}", source.display()))?;
            Kind::WebExtension
        } else if name.ends_with(".user.js") {
            std::fs::copy(source, staging.join("script.user.js")).map_err(|e| e.to_string())?;
            Kind::UserScript
        } else if name.ends_with(".xpi") || name.ends_with(".zip") || name.ends_with(".crx") {
            unzip(source, staging)?;
            Kind::WebExtension
        } else {
            return Err("Choose an extension folder, an .xpi or .zip file, or a .user.js script".into());
        };

        let id = match kind {
            Kind::UserScript => {
                let text = std::fs::read_to_string(staging.join("script.user.js")).map_err(|e| e.to_string())?;
                let header = parse_userscript(&text);
                let namespace = header.get("namespace").cloned().unwrap_or_default();
                let name = header.get("name").cloned().ok_or("The userscript has no @name")?;
                format!("userscript:{namespace}/{name}")
            }
            Kind::WebExtension => {
                let manifest = read_manifest(staging)?;
                // Localized: many Chrome extensions are all named "__MSG_appName__".
                gecko_id(&manifest).unwrap_or_else(|| {
                    let raw = manifest["name"].as_str().unwrap_or_default();
                    let name = localize(raw, &load_messages(staging, &manifest));
                    // Up to version 0.1.0 the id came from the placeholder and from ASCII letters only;
                    // such an install keeps it.
                    let ascii: String = raw.chars().map(|c| if c.is_ascii() { c } else { '-' }).collect();
                    let old_id = format!("{}@rbrowser", slug(&ascii));
                    if self.list.iter().any(|a| a.meta.id == old_id && a.name == name) {
                        return old_id;
                    }
                    format!("{}@rbrowser", slug(&name))
                })
            }
        };

        let installed = self.list.iter().position(|a| a.meta.id == id);
        let (host, enabled) = match installed {
            Some(i) => (self.list[i].meta.host.clone(), self.list[i].meta.enabled),
            None => (format!("x{}", &uuid::Uuid::new_v4().simple().to_string()[..16]), true),
        };
        // Checked, and swapped in, before the installed version goes: a broken update must not remove it.
        let mut addon = load_addon(Installed { id: id.clone(), host: host.clone(), kind, enabled }, staging.to_path_buf());
        if let Some(e) = &addon.error {
            return Err(e.clone());
        }
        let (dir, old) = (self.dir_for(&host), self.dir_for(&format!("_old-{host}")));
        let _ = std::fs::remove_dir_all(&old);
        if installed.is_some() && dir.exists() {
            std::fs::rename(&dir, &old).map_err(|e| format!("Could not replace the installed version: {e}"))?;
        }
        if let Err(e) = std::fs::rename(staging, &dir) {
            let _ = std::fs::rename(&old, &dir);
            return Err(format!("Could not install: {e}"));
        }
        let _ = std::fs::remove_dir_all(&old);
        addon.dir = dir;
        match installed {
            Some(i) => self.list[i] = addon,
            None => self.list.push(addon),
        }
        self.generation += 1;
        self.save_list()?;
        Ok(id)
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        if let Some(a) = self.list.iter_mut().find(|a| a.meta.id == id) {
            a.meta.enabled = enabled;
            self.generation += 1;
        }
        self.save_list()
    }

    /// Removes the add-on, its files and its stored data.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let Some(i) = self.list.iter().position(|a| a.meta.id == id) else { return Ok(()) };
        let old = self.old_storage_path(id).filter(|old| !self.old_storage_shared(id, old));
        for path in ["local", "sync"].iter().filter_map(|area| self.storage_path(id, area)).chain(old) {
            let _ = std::fs::remove_file(path);
        }
        let addon = self.list.remove(i);
        let _ = std::fs::remove_dir_all(&addon.dir);
        self.storage.retain(|(owner, _), _| owner != id);
        self.generation += 1;
        self.save_list()
    }

    /// `host` -> folder, for serving extension files.
    pub fn origins(&self) -> HashMap<String, PathBuf> {
        self.list
            .iter()
            .filter(|a| a.meta.enabled && a.meta.kind == Kind::WebExtension)
            .map(|a| (a.meta.host.clone(), a.dir.clone()))
            .collect()
    }

    pub fn any_enabled(&self) -> bool {
        self.list.iter().any(|a| a.meta.enabled && a.error.is_none())
    }

    /// The script a tab registers with `Page.addScriptToEvaluateOnNewDocument`.
    pub fn loader(&mut self, secret: &str) -> String {
        let ids: Vec<String> = self.list.iter().filter(|a| a.meta.enabled && a.error.is_none()).map(|a| a.meta.id.clone()).collect();
        let exts: Vec<Value> = ids
            .iter()
            .map(|id| {
                let values = Value::Object(self.storage_for(id, "local").clone());
                let a = self.list.iter().find(|a| &a.meta.id == id).expect("listed above");
                json!({
                    "id": a.meta.id,
                    "host": a.meta.host,
                    "name": a.name,
                    "version": a.version,
                    "userscript": a.meta.kind == Kind::UserScript,
                    "manifest": a.manifest,
                    "messages": a.messages,
                    "values": values,
                    "scripts": a.scripts.iter().map(|s| json!({
                        "include": s.include, "exclude": s.exclude, "js": s.js, "css": s.css,
                        "runAt": s.run_at, "allFrames": s.all_frames,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        // Add-on code goes in last, so its text can't be mistaken for a placeholder.
        LOADER_JS
            .replace("\"__RB_SECRET__\"", &Value::String(secret.into()).to_string())
            .replace("\"__RB_ORIGIN_SUFFIX__\"", &Value::String(EXT_ORIGIN_SUFFIX.into()).to_string())
            .replace("\"__RB_EXTENSIONS__\"", &Value::Array(exts).to_string())
    }

    // ---- storage ----

    /// The file of a storage area; `None` for `session`, which lives in memory only.
    fn storage_path(&self, id: &str, area: &str) -> Option<PathBuf> {
        let host = &self.list.iter().find(|a| a.meta.id == id)?.meta.host;
        let file = match area {
            "local" => format!("{host}.json"),
            "sync" => format!("{host}.sync.json"),
            _ => return None,
        };
        Some(self.root.as_ref()?.join("storage").join(file))
    }

    /// Up to version 0.1.0 one file held every area, named after the id: ids that differ only in
    /// other characters ("userscript:/脚本", "userscript:/测试") shared it.
    fn old_storage_path(&self, id: &str) -> Option<PathBuf> {
        let file: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        Some(self.root.as_ref()?.join("storage").join(format!("{file}.json")))
    }

    /// Whether another add-on still has to take its data from this file.
    fn old_storage_shared(&self, id: &str, old: &Path) -> bool {
        self.list.iter().map(|a| &a.meta.id).any(|other| other != id
            && self.old_storage_path(other).is_some_and(|path| path == old)
            && self.storage_path(other, "local").is_some_and(|path| !path.exists()))
    }

    /// Both areas start with what the add-on had stored before they were kept apart.
    fn migrate_storage(&self, id: &str) {
        let (Some(local), Some(sync), Some(old)) = (self.storage_path(id, "local"), self.storage_path(id, "sync"), self.old_storage_path(id)) else { return };
        if !local.exists() && old.exists() {
            let shared = self.old_storage_shared(id, &old);
            let _ = std::fs::copy(&old, sync);
            let _ = if shared { std::fs::copy(old, local).map(|_| ()) } else { std::fs::rename(old, local) };
        }
    }

    fn storage_for(&mut self, id: &str, area: &str) -> &mut Map<String, Value> {
        let key = (id.to_string(), area.to_string());
        if !self.storage.contains_key(&key) {
            self.migrate_storage(id);
            let loaded = self.storage_path(id, area).map(|path| store::load(&path)).unwrap_or_default();
            self.storage.insert(key.clone(), loaded);
        }
        self.storage.get_mut(&key).expect("inserted above")
    }

    /// `storage.<area>.*` for extension `id`. Returns the result and, for writes, the
    /// `storage.onChanged` changes to broadcast.
    pub fn storage_call(&mut self, id: &str, area: &str, method: &str, args: &[Value]) -> Result<(Value, Option<Value>), String> {
        if !self.list.iter().any(|a| a.meta.id == id) {
            return Err("Unknown add-on".into());
        }
        if !matches!(area, "local" | "sync" | "session") {
            return Err(format!("storage.{area} is not supported"));
        }
        let arg = args.first().cloned().unwrap_or(Value::Null);
        let data = self.storage_for(id, area);
        let mut changes = Map::new();
        let result = match method {
            "get" => Value::Object(match &arg {
                Value::Null => data.clone(),
                Value::String(k) => data.get(k).map(|v| Map::from_iter([(k.clone(), v.clone())])).unwrap_or_default(),
                Value::Array(keys) => keys.iter().filter_map(|k| k.as_str()).filter_map(|k| Some((k.to_string(), data.get(k)?.clone()))).collect(),
                Value::Object(defaults) => defaults.iter().map(|(k, d)| (k.clone(), data.get(k).cloned().unwrap_or_else(|| d.clone()))).collect(),
                _ => return Err("storage.get: keys must be null, a string, an array or an object".into()),
            }),
            "set" => {
                let Value::Object(items) = arg else { return Err("storage.set: expected an object".into()) };
                for (k, v) in items {
                    let old = data.insert(k.clone(), v.clone());
                    changes.insert(k, json!({ "oldValue": old, "newValue": v }));
                }
                Value::Null
            }
            "remove" => {
                let keys: Vec<String> = match arg {
                    Value::String(k) => vec![k],
                    Value::Array(a) => a.into_iter().filter_map(|k| k.as_str().map(String::from)).collect(),
                    _ => return Err("storage.remove: expected a key or keys".into()),
                };
                for k in keys {
                    if let Some(old) = data.remove(&k) {
                        changes.insert(k, json!({ "oldValue": old }));
                    }
                }
                Value::Null
            }
            "clear" => {
                for (k, old) in std::mem::take(data) {
                    changes.insert(k, json!({ "oldValue": old }));
                }
                Value::Null
            }
            other => return Err(format!("storage.{other} is not supported")),
        };
        if changes.is_empty() {
            return Ok((result, None));
        }
        let snapshot = data.clone();
        if let Some(path) = self.storage_path(id, area) {
            store::save(&path, &snapshot).map_err(|e| format!("Could not save add-on data: {e}"))?;
        }
        Ok((result, Some(Value::Object(changes))))
    }
}

fn load_addon(meta: Installed, dir: PathBuf) -> Addon {
    let mut addon = Addon {
        meta,
        dir,
        name: String::new(),
        version: String::new(),
        description: String::new(),
        manifest: Value::Null,
        messages: Map::new(),
        scripts: Vec::new(),
        error: None,
    };
    let result = match addon.meta.kind {
        Kind::UserScript => load_userscript(&mut addon),
        Kind::WebExtension => load_webextension(&mut addon),
    };
    if let Err(e) = result {
        if addon.name.is_empty() {
            addon.name = addon.meta.id.clone();
        }
        addon.error = Some(e);
    }
    addon
}

fn load_userscript(a: &mut Addon) -> Result<(), String> {
    let text = std::fs::read_to_string(a.dir.join("script.user.js")).map_err(|e| format!("Script missing: {e}"))?;
    let header = parse_userscript_multi(&text);
    let one = |k: &str| header.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let all = |k: &str| header.iter().filter(|(key, _)| key == k).map(|(_, v)| v.clone()).collect::<Vec<_>>();
    a.name = one("name");
    a.version = one("version");
    a.description = one("description");
    let mut include: Vec<String> = all("match").iter().filter_map(|p| match_pattern_regex(p)).collect();
    include.extend(all("include").iter().map(|g| glob_regex(g)));
    let mut exclude: Vec<String> = all("exclude-match").iter().filter_map(|p| match_pattern_regex(p)).collect();
    exclude.extend(all("exclude").iter().map(|g| glob_regex(g)));
    if include.is_empty() {
        return Err("The userscript has no @match or @include".into());
    }
    let run_at = match one("run-at").as_str() {
        "document-start" => "document_start",
        "document-idle" => "document_idle",
        _ => "document_end",
    };
    a.manifest = json!({ "name": a.name, "version": a.version, "description": a.description });
    a.scripts.push(ContentScript { include, exclude, js: text, css: String::new(), run_at: run_at.into(), all_frames: !header.iter().any(|(k, _)| k == "noframes") });
    Ok(())
}

fn load_webextension(a: &mut Addon) -> Result<(), String> {
    let manifest = read_manifest(&a.dir)?;
    a.messages = load_messages(&a.dir, &manifest);
    let msg = |v: &Value| localize(v.as_str().unwrap_or_default(), &a.messages);
    a.name = msg(&manifest["name"]);
    a.version = manifest["version"].as_str().unwrap_or_default().to_string();
    a.description = msg(&manifest["description"]);
    let mut scripts = Vec::new();
    for cs in manifest["content_scripts"].as_array().into_iter().flatten() {
        let strings = |k: &str| cs[k].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(String::from).collect::<Vec<_>>();
        let mut include: Vec<String> = strings("matches").iter().filter_map(|p| match_pattern_regex(p)).collect();
        if include.is_empty() {
            continue;
        }
        let mut exclude: Vec<String> = strings("exclude_matches").iter().filter_map(|p| match_pattern_regex(p)).collect();
        exclude.extend(strings("exclude_globs").iter().map(|g| glob_regex(g)));
        let globs: Vec<String> = strings("include_globs").iter().map(|g| glob_regex(g)).collect();
        if !globs.is_empty() {
            // shortcut: include_globs narrows matches in Firefox; here it widens them. Rarely used.
            include.extend(globs);
        }
        let read = |files: Vec<String>| -> Result<String, String> {
            let mut out = String::new();
            for f in files {
                let path = safe_join(&a.dir, &f).ok_or_else(|| format!("Bad file name {f}"))?;
                out += &std::fs::read_to_string(&path).map_err(|e| format!("{f}: {e}"))?;
                out += "\n;\n";
            }
            Ok(out)
        };
        scripts.push(ContentScript {
            include,
            exclude,
            js: read(strings("js"))?,
            css: read(strings("css"))?,
            run_at: cs["run_at"].as_str().unwrap_or("document_idle").to_string(),
            all_frames: cs["all_frames"].as_bool().unwrap_or(false),
        });
    }
    a.scripts = scripts;
    a.manifest = manifest;
    Ok(())
}

/// The default locale's messages; empty when the add-on has none.
fn load_messages(dir: &Path, manifest: &Value) -> Map<String, Value> {
    manifest["default_locale"].as_str()
        .and_then(|locale| safe_join(dir, &format!("_locales/{locale}/messages.json")))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

fn read_manifest(dir: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(dir.join("manifest.json")).map_err(|_| "No manifest.json found".to_string())?;
    // Some manifests carry a BOM or // comments.
    let cleaned: String = text.trim_start_matches('\u{feff}').lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let manifest: Value = serde_json::from_str(&cleaned).map_err(|e| format!("manifest.json is not valid JSON: {e}"))?;
    if !manifest["name"].is_string() {
        return Err("manifest.json has no name".into());
    }
    Ok(manifest)
}

fn gecko_id(m: &Value) -> Option<String> {
    let settings = if m["browser_specific_settings"].is_object() { &m["browser_specific_settings"] } else { &m["applications"] };
    settings["gecko"]["id"].as_str().map(String::from)
}

/// `__MSG_name__` -> the locale's message.
fn localize(s: &str, messages: &Map<String, Value>) -> String {
    match s.strip_prefix("__MSG_").and_then(|r| r.strip_suffix("__")) {
        Some(key) => messages
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .and_then(|(_, v)| v["message"].as_str())
            .unwrap_or(s)
            .to_string(),
        None => s.to_string(),
    }
}

fn slug(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    s.trim_matches('-').to_string()
}

/// Whether a command line argument names an add-on to install (anything else is a URL).
pub fn is_addon_file(arg: &str) -> bool {
    let name = arg.to_ascii_lowercase();
    Path::new(arg).is_file() && [".xpi", ".zip", ".crx", ".user.js"].iter().any(|e| name.ends_with(e))
}

/// Joins a manifest-relative path under `dir`, refusing anything that would leave it.
pub fn safe_join(dir: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = dir.to_path_buf();
    for part in rel.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return None,
            p if p.contains(':') => return None,
            p => out.push(p),
        }
    }
    Some(out)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        let dest = to.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

fn unzip(archive: &Path, to: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("Not a valid add-on archive: {e}"))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        // enclosed_name rejects absolute paths and `..` that escape the folder.
        let rel = entry.enclosed_name().ok_or_else(|| format!("Unsafe path in archive: {:?}", entry.name().unwrap_or_default()))?;
        let out = to.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else if entry.is_file() {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut f = std::fs::File::create(&out).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// `// @key value` lines of a userscript header (first value per key).
pub fn parse_userscript(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (k, v) in parse_userscript_multi(text) {
        out.entry(k).or_insert(v);
    }
    out
}

fn parse_userscript_multi(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("// ==UserScript==") {
            inside = true;
        } else if l.starts_with("// ==/UserScript==") {
            break;
        } else if inside {
            if let Some(rest) = l.strip_prefix("//").map(str::trim_start).and_then(|r| r.strip_prefix('@')) {
                let (k, v) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                out.push((k.to_string(), v.trim().to_string()));
            }
        }
    }
    out
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\^$.|?*+()[]{}/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A WebExtension match pattern as a JavaScript regex source, matched against the URL
/// without its fragment. `None` for invalid patterns.
pub fn match_pattern_regex(p: &str) -> Option<String> {
    if p == "<all_urls>" {
        return Some(r"^(https?|wss?|ftp|file|data):".into());
    }
    let (scheme, rest) = p.split_once("://")?;
    let scheme = match scheme {
        "*" => "(https?|wss?)".to_string(),
        "http" | "https" | "ws" | "wss" | "ftp" | "file" | "data" => scheme.to_string(),
        _ => return None,
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => return None,
    };
    let host = match host {
        "*" => "[^/]*".to_string(),
        h if h.starts_with("*.") => format!(r"([^/]*\.)?{}", regex_escape(&h[2..])),
        h if h.contains('*') => return None,
        h => regex_escape(h),
    };
    let path = regex_escape(path).replace(r"\*", ".*");
    Some(format!("^{scheme}://{host}(:[0-9]+)?{path}$"))
}

/// A userscript `@include` glob (`*` = anything) or `/regex/`.
pub fn glob_regex(g: &str) -> String {
    if g.len() > 2 && g.starts_with('/') && g.ends_with('/') {
        return g[1..g.len() - 1].to_string();
    }
    if g == "*" {
        return ".*".into();
    }
    format!("^{}$", regex_escape(g).replace(r"\*", ".*"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn is_match(pattern: &str, url: &str) -> bool {
        regex::Regex::new(&match_pattern_regex(pattern).expect("valid pattern")).unwrap().is_match(url)
    }

    #[test]
    fn match_patterns() {
        assert!(is_match("*://*.example.com/*", "https://example.com/"));
        assert!(is_match("*://*.example.com/*", "http://a.b.example.com/x?y"));
        assert!(!is_match("*://*.example.com/*", "https://notexample.com/"));
        assert!(!is_match("*://*.example.com/*", "https://example.com.evil.org/"));
        assert!(is_match("https://example.com/path/*", "https://example.com:8443/path/a"));
        assert!(!is_match("https://example.com/path/*", "https://example.com/other"));
        assert!(!is_match("https://example.com/*", "http://example.com/"));
        assert!(is_match("<all_urls>", "https://anything.test/"));
        assert!(match_pattern_regex("https://ex*ample.com/").is_none());
        assert!(match_pattern_regex("chrome://settings/").is_none());
        let g = regex::Regex::new(&glob_regex("https://*.wikipedia.org/wiki/*")).unwrap();
        assert!(g.is_match("https://en.wikipedia.org/wiki/Rust"));
        assert!(!g.is_match("https://en.wikipedia.org/w/index.php"));
    }

    #[test]
    fn userscript_header() {
        let h = parse_userscript_multi("// ==UserScript==\n// @name   Test\n// @match https://a.test/*\n// @match https://b.test/*\n// @run-at document-start\n// ==/UserScript==\n// @name ignored");
        assert_eq!(h.iter().filter(|(k, _)| k == "match").count(), 2);
        assert_eq!(parse_userscript("// ==UserScript==\n// @name   Test\n// ==/UserScript==")["name"], "Test");
    }

    #[test]
    fn safe_join_refuses_escapes() {
        let d = Path::new("C:/ext");
        assert_eq!(safe_join(d, "js/a.js"), Some(PathBuf::from("C:/ext/js/a.js")));
        assert_eq!(safe_join(d, "/js/./a.js"), Some(PathBuf::from("C:/ext/js/a.js")));
        assert_eq!(safe_join(d, "../secret"), None);
        assert_eq!(safe_join(d, "js/../../x"), None);
        assert_eq!(safe_join(d, "C:/Windows/win.ini"), None);
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rbrowser-addons-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn install_xpi_storage_and_remove() {
        let dir = temp("xpi");
        let xpi = dir.join("demo.xpi");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&xpi).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("manifest.json", opts).unwrap();
            z.write_all(br#"{"manifest_version":2,"name":"__MSG_n__","version":"1.2","default_locale":"en",
                "browser_specific_settings":{"gecko":{"id":"demo@example.org"}},
                "content_scripts":[{"matches":["*://*.example.com/*"],"js":["cs.js"],"css":["cs.css"],"run_at":"document_end"}]}"#).unwrap();
            z.start_file("_locales/en/messages.json", opts).unwrap();
            z.write_all(br#"{"n":{"message":"Demo Add-on"}}"#).unwrap();
            z.start_file("cs.js", opts).unwrap();
            z.write_all(b"document.title = 'changed';").unwrap();
            z.start_file("cs.css", opts).unwrap();
            z.write_all(b"body{color:red}").unwrap();
            z.finish().unwrap();
        }
        let profile = dir.join("profile");
        let mut addons = Addons::open(Some(&profile));
        let id = addons.install(&xpi).expect("installs");
        assert_eq!(id, "demo@example.org");
        let a = &addons.list[0];
        assert_eq!((a.name.as_str(), a.version.as_str()), ("Demo Add-on", "1.2"));
        assert_eq!(a.scripts[0].run_at, "document_end");
        assert!(a.scripts[0].js.contains("changed") && a.scripts[0].css.contains("color:red"));

        let (_, changes) = addons.storage_call(&id, "local", "set", &[json!({ "k": 1 })]).unwrap();
        assert_eq!(changes.unwrap()["k"]["newValue"], 1);
        let (got, _) = addons.storage_call(&id, "local", "get", &[json!({ "k": 0, "missing": "d" })]).unwrap();
        assert_eq!(got, json!({ "k": 1, "missing": "d" }));

        // Survives a restart.
        let mut again = Addons::open(Some(&profile));
        assert_eq!(again.list.len(), 1);
        assert_eq!(again.storage_call(&id, "local", "get", &[Value::Null]).unwrap().0, json!({ "k": 1 }));
        assert!(again.loader("s3cret").contains("\"s3cret\""));

        again.remove(&id).unwrap();
        assert!(Addons::open(Some(&profile)).list.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn zip_slip_is_refused() {
        let dir = temp("slip");
        let xpi = dir.join("evil.xpi");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&xpi).unwrap());
            z.start_file("../../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
        }
        let mut addons = Addons::open(Some(&dir.join("profile")));
        let err = addons.install(&xpi).unwrap_err();
        assert!(err.contains("Unsafe path"), "{err}");
        assert!(!dir.join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An unpacked extension without a Gecko id, named like many Chrome ones.
    fn unpacked(dir: &Path, name: &str, script: &str) -> PathBuf {
        let source = dir.join(name);
        std::fs::create_dir_all(source.join("_locales/en")).unwrap();
        std::fs::write(source.join("manifest.json"), r#"{"name":"__MSG_appName__","version":"1","default_locale":"en","content_scripts":[{"matches":["<all_urls>"],"js":["cs.js"]}]}"#).unwrap();
        std::fs::write(source.join("_locales/en/messages.json"), json!({ "appName": { "message": name } }).to_string()).unwrap();
        if !script.is_empty() {
            std::fs::write(source.join("cs.js"), script).unwrap();
        }
        source
    }

    #[test]
    fn extensions_with_the_same_placeholder_name_are_different_add_ons() {
        let dir = temp("names");
        let mut addons = Addons::open(Some(&dir.join("profile")));
        for name in ["First", "Second", "脚本"] {
            addons.install(&unpacked(&dir, name, "1")).unwrap();
        }
        assert_eq!(addons.list.iter().map(|a| a.meta.id.as_str()).collect::<Vec<_>>(), ["first@rbrowser", "second@rbrowser", "脚本@rbrowser"]);
        assert!(addons.install(&dir).unwrap_err().contains("manifest.json"), "a folder that is no extension");
        addons.list[0].meta.id = "msg-appname@rbrowser".into(); // as version 0.1.0 named it
        addons.install(&dir.join("First")).unwrap();
        addons.install(&dir.join("Second")).unwrap();
        assert_eq!(addons.list.iter().map(|a| a.meta.id.as_str()).collect::<Vec<_>>(), ["msg-appname@rbrowser", "second@rbrowser", "脚本@rbrowser"]);
        let plain = dir.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("manifest.json"), r#"{"name":"Übersetzer","version":"1"}"#).unwrap();
        addons.install(&plain).unwrap();
        addons.list[3].meta.id = "bersetzer@rbrowser".into();
        assert_eq!(addons.install(&plain).unwrap(), "bersetzer@rbrowser");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_update_keeps_the_installed_version() {
        let dir = temp("update");
        let profile = dir.join("profile");
        let mut addons = Addons::open(Some(&profile));
        let source = unpacked(&dir, "Demo", "old");
        addons.install(&source).unwrap();
        std::fs::remove_file(source.join("cs.js")).unwrap();
        assert!(addons.install(&source).is_err(), "its content script is missing");
        for a in [&addons.list, &Addons::open(Some(&profile)).list] {
            assert!(a.len() == 1 && a[0].error.is_none() && a[0].scripts[0].js.starts_with("old"), "{a:?}");
        }
        std::fs::write(source.join("cs.js"), "new").unwrap();
        addons.install(&source).unwrap();
        assert!(Addons::open(Some(&profile)).list[0].scripts[0].js.starts_with("new"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn storage_is_kept_apart_by_add_on_and_area() {
        let dir = temp("areas");
        let profile = dir.join("profile");
        let mut addons = Addons::open(Some(&profile));
        let ids: Vec<String> = ["脚本", "测试"].iter().map(|name| {
            let path = dir.join(format!("{name}.user.js"));
            std::fs::write(&path, format!("// ==UserScript==\n// @name {name}\n// @match *://*/*\n// ==/UserScript==")).unwrap();
            addons.install(&path).unwrap()
        }).collect();
        // What an older version stored, in one file per lossy id.
        std::fs::create_dir_all(profile.join("extensions/storage")).unwrap();
        std::fs::write(addons.old_storage_path(&ids[0]).unwrap(), r#"{"old":1}"#).unwrap();
        let get = |a: &mut Addons, id: &str, area: &str| a.storage_call(id, area, "get", &[Value::Null]).unwrap().0;
        assert_eq!(get(&mut addons, &ids[0], "sync"), json!({ "old": 1 }));
        assert_eq!(get(&mut addons, &ids[1], "local"), json!({ "old": 1 }), "it was the other script's file too");
        assert!(!addons.old_storage_path(&ids[0]).unwrap().exists(), "taken over by both");
        addons.storage_call(&ids[1], "local", "set", &[json!({ "l": 1 })]).unwrap();
        assert_eq!(get(&mut addons, &ids[1], "sync"), json!({ "old": 1 }), "local data stays out of sync");
        addons.storage_call(&ids[0], "sync", "set", &[json!({ "s": 2 })]).unwrap();
        addons.storage_call(&ids[0], "session", "set", &[json!({ "t": 3 })]).unwrap();
        addons.storage_call(&ids[0], "local", "clear", &[]).unwrap();
        let mut again = Addons::open(Some(&profile));
        assert_eq!(get(&mut again, &ids[0], "sync"), json!({ "old": 1, "s": 2 }), "clearing local keeps sync");
        assert_eq!(get(&mut again, &ids[0], "local"), json!({}));
        assert_eq!(get(&mut again, &ids[0], "session"), json!({}), "session data ends with the browser");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn install_userscript() {
        let dir = temp("us");
        let path = dir.join("hello.user.js");
        std::fs::write(&path, "// ==UserScript==\n// @name Hello\n// @namespace test\n// @match *://*.example.com/*\n// ==/UserScript==\nconsole.log(1)").unwrap();
        let mut addons = Addons::open(Some(&dir.join("profile")));
        assert_eq!(addons.install(&path).unwrap(), "userscript:test/Hello");
        assert_eq!(addons.list[0].scripts[0].run_at, "document_end");
        let _ = std::fs::remove_dir_all(dir);
    }
}
