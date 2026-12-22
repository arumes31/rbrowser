//! Video and audio decoding through Windows Media Foundation, which uses the GPU's
//! decoder when one is available. Input is the whole file (or MediaSource segments) in
//! memory; output is BGRA frames and interleaved f32 audio, each with its timestamp.

#[cfg(windows)]
mod mf;
#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod player;
pub mod mse;
#[cfg(windows)]
pub use mf::Decoder;

/// One decoded picture.
pub struct VideoFrame {
    /// Presentation time in microseconds.
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, B G R A, top row first, alpha 255.
    pub bgra: Vec<u8>,
}

/// A run of decoded audio.
pub struct AudioChunk {
    pub pts_us: i64,
    pub channels: u16,
    pub sample_rate: u32,
    /// Interleaved samples, -1.0..1.0.
    pub samples: Vec<f32>,
}

/// What the decoder found in the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub duration_us: i64,
    pub width: u32,
    pub height: u32,
    pub has_video: bool,
    pub has_audio: bool,
}

/// Answer for `canPlayType`: "probably", "maybe" or "" (the HTML spec's strings).
/// HEVC needs an installed decoder (an optional Windows extension); asked once.
fn hevc() -> bool {
    #[cfg(windows)]
    {
        static HEVC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *HEVC.get_or_init(|| mf::has_video_decoder(windows::Win32::Media::MediaFoundation::MFVideoFormat_HEVC))
    }
    #[cfg(not(windows))]
    false
}

pub fn can_play_type(mime: &str) -> &'static str {
    let lower = mime.to_ascii_lowercase();
    let (container, codecs) = match lower.split_once(';') {
        Some((c, rest)) => (c.trim(), rest.trim()),
        None => (lower.trim(), ""),
    };
    if !matches!(container, "video/mp4" | "audio/mp4" | "audio/mpeg" | "audio/mp3" | "audio/aac" | "video/quicktime" | "audio/x-m4a") {
        return "";
    }
    let Some(list) = codecs.strip_prefix("codecs=") else { return "maybe" };
    let list = list.trim_matches(|c| c == '"' || c == '\'');
    let supported = list.split(',').map(str::trim).all(|c| {
        // H.264, HEVC (when the system has the decoder), AAC, MP3.
        c.starts_with("avc1") || c.starts_with("avc3") || c.starts_with("mp4a") || c == "mp3" || ((c.starts_with("hvc1") || c.starts_with("hev1")) && hevc())
    });
    if supported { "probably" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_play_type_answers_like_a_browser() {
        assert_eq!(can_play_type("video/mp4"), "maybe");
        assert_eq!(can_play_type(r#"video/mp4; codecs="avc1.42E01E, mp4a.40.2""#), "probably");
        assert_eq!(can_play_type(r#"video/webm; codecs="vp9""#), "");
        // HEVC only with an installed decoder: claiming it otherwise makes sites pick streams we cannot show.
        assert_eq!(can_play_type(r#"video/mp4; codecs="hvc1.1.6.L93.B0""#) == "probably", hevc());
        assert_eq!(can_play_type(r#"video/mp4; codecs="vp09.00.10.08""#), "");
        assert_eq!(can_play_type("application/vnd.apple.mpegurl"), "");
    }
}
