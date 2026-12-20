//! Small JSON files in the profile folder, written atomically (temp file + rename).

use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

/// The profile folder: `RBROWSER_PROFILE` if set, else `%LOCALAPPDATA%\rBrowser`.
pub fn profile_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RBROWSER_PROFILE") {
        return Some(PathBuf::from(dir));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("rBrowser"))
}

/// Missing or unreadable files give the default; a corrupt file is kept as `.bad` so it isn't lost.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(path) else { return T::default() };
    serde_json::from_str(&text).unwrap_or_else(|_| {
        let _ = std::fs::rename(path, path.with_extension("json.bad"));
        T::default()
    })
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)
}
