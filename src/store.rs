//! Small JSON files in the profile folder, written atomically (temp file + rename), and the
//! lock that keeps the folder to one running browser.

use serde::{Serialize, de::DeserializeOwned};
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The profile folder: `RBROWSER_PROFILE` if set, else `%LOCALAPPDATA%\rBrowser`.
pub fn profile_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RBROWSER_PROFILE") {
        return Some(PathBuf::from(dir));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("rBrowser"))
}

/// A missing file gives the default; a corrupt file is kept as `.bad` so it isn't lost.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    // A virus scanner or a sync tool can hold the file for a moment. Starting empty would
    // overwrite it with the next save, so wait for it.
    let mut read = std::fs::read(path);
    for _ in 0..10 {
        match &read {
            Err(e) if e.kind() != ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
            _ => break,
        }
        read = std::fs::read(path);
    }
    let Ok(bytes) = read else { return T::default() };
    // Notepad can save UTF-8 with a byte order mark.
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).unwrap_or_else(|_| {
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

/// Takes the profile for this process. `Err(Running)` while another rBrowser has it: two would
/// overwrite each other's bookmarks, cookies and add-ons. Keep the file open until exit.
pub fn lock_profile(dir: &Path) -> Result<Option<File>, Running> {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("lock");
    // Opening is enough to lock, so a read-only lock file works too. A folder that can't be opened
    // at all can't be saved to either.
    let Ok(file) = File::create(&path).or_else(|_| File::open(&path)) else { return Ok(None) };
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Err(Running),
        // Also a drive without file locks: better unprotected than no browser.
        _ => Ok(Some(file)),
    }
}

#[derive(Debug)]
pub struct Running;

/// Hands a command line argument (empty: only show the window) to the running rBrowser.
pub fn send_open_request(dir: &Path, arg: &str) -> std::io::Result<()> {
    let tmp = dir.join(format!("open-request.{}.tmp", std::process::id()));
    std::fs::write(&tmp, arg)?;
    std::fs::rename(&tmp, dir.join(format!("open-request.{}", std::process::id())))
}

/// What other starts handed over since the last call.
pub fn take_open_requests(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries.flatten().map(|entry| entry.path())
        .filter(|path| path.file_stem().is_some_and(|name| name == "open-request"))
        .filter_map(|path| {
            let arg = std::fs::read_to_string(&path).ok()?;
            std::fs::remove_file(&path).ok()?;
            Some(arg)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_browser_per_profile_and_the_second_hands_over() {
        let dir = std::env::temp_dir().join(format!("rbrowser-lock-{}", std::process::id()));
        let first = lock_profile(&dir).unwrap();
        assert!(first.is_some() && lock_profile(&dir).is_err());
        assert!(take_open_requests(&dir).is_empty());
        send_open_request(&dir, "https://example.com/").unwrap();
        std::fs::write(dir.join("open-request.1"), "https://example.org/").unwrap(); // another process
        let mut taken = take_open_requests(&dir);
        taken.sort();
        assert_eq!(taken, ["https://example.com/", "https://example.org/"]);
        assert!(take_open_requests(&dir).is_empty(), "taken once");
        drop(first);
        let lock = dir.join("lock");
        let set_readonly = |on| {
            let mut permissions = std::fs::metadata(&lock).unwrap().permissions();
            permissions.set_readonly(on);
            std::fs::set_permissions(&lock, permissions).unwrap();
        };
        set_readonly(true);
        let again = lock_profile(&dir).unwrap();
        assert!(again.is_some() && lock_profile(&dir).is_err(), "free again after exit, also when read-only");
        set_readonly(false);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_byte_order_mark_is_fine_and_other_encodings_are_kept_aside() {
        let dir = std::env::temp_dir().join(format!("rbrowser-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.json");
        std::fs::write(&path, b"\xef\xbb\xbf[1, 2]").unwrap();
        assert_eq!(load::<Vec<u32>>(&path), [1, 2]);
        std::fs::write(&path, b"\xff\xfe[\x001\x00]\x00").unwrap(); // UTF-16, as Notepad's "Unicode"
        assert_eq!(load::<Vec<u32>>(&path), [0u32; 0]);
        assert!(dir.join("x.json.bad").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
