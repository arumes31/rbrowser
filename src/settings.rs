//! User settings in `<profile>/settings.json`. Written with the defaults on first start, so the
//! file documents every option.

use crate::identity::Identity;
use crate::store;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Background tabs unused this long are unloaded (their page is closed and reloads when
    /// the tab is selected again). 0 turns unloading off.
    pub unload_tabs_after_minutes: u64,
    /// Never unload a tab whose page is playing video or audio.
    pub keep_tabs_playing_media: bool,
    /// Never unload a tab with typed form input that was not sent yet.
    pub keep_tabs_with_unsaved_forms: bool,
    /// Connect with Chrome's TLS and HTTP/2 handshake (the wreq transport) instead of rustls.
    /// Takes effect on the next start; ignored in builds without the `chrome-network` feature.
    pub chrome_like_network: bool,
    /// The browser new tabs say they are: "chrome", "edge" or "firefox".
    pub identify_as: Identity,
    /// Check GitHub Releases for updates automatically and offer one-click install.
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { unload_tabs_after_minutes: 15, keep_tabs_playing_media: true, keep_tabs_with_unsaved_forms: true, chrome_like_network: true, identify_as: Identity::Chrome, auto_update: true }
    }
}

impl Settings {
    /// Loads the settings, writing the file (with any new options filled in) when it differs.
    pub fn open(profile: Option<&Path>) -> Self {
        let Some(path) = profile.map(|p| p.join("settings.json")) else { return Self::default() };
        let settings: Settings = store::load(&path);
        let on_disk: Option<serde_json::Value> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok());
        if on_disk != serde_json::to_value(&settings).ok() {
            let _ = store::save(&path, &settings);
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_written_and_partial_files_completed() {
        let dir = std::env::temp_dir().join(format!("rbrowser-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Settings::open(Some(&dir)), Settings::default());
        let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(text.contains("\"unload_tabs_after_minutes\": 15") && text.contains("\"keep_tabs_playing_media\": true")
            && text.contains("\"chrome_like_network\": true") && text.contains("\"identify_as\": \"chrome\"") && text.contains("\"auto_update\": true"), "{text}");
        std::fs::write(dir.join("settings.json"), r#"{ "unload_tabs_after_minutes": 0 }"#).unwrap();
        let s = Settings::open(Some(&dir));
        assert_eq!((s.unload_tabs_after_minutes, s.keep_tabs_playing_media, s.auto_update), (0, true, true));
        assert!(std::fs::read_to_string(dir.join("settings.json")).unwrap().contains("auto_update"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
