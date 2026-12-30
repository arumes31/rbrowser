//! Which browser a tab says it is. Pages still run in Obscura; the engine derives the TLS and
//! HTTP/2 handshake, the headers and what scripts see from the User-Agent.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Identity {
    #[default]
    Chrome,
    Edge,
    Firefox,
}

impl Identity {
    pub const ALL: [Self; 3] = [Self::Chrome, Self::Edge, Self::Firefox];

    pub fn label(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Firefox => "Firefox",
        }
    }

    /// The newest versions wreq-util has a handshake for (engine/obscura/vendor/wreq-util); raise both together.
    pub fn user_agent(self) -> &'static str {
        match self {
            Self::Chrome => "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36",
            Self::Edge => "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36 Edg/148.0.0.0",
            Self::Firefox => "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:151.0) Gecko/20100101 Firefox/151.0",
        }
    }
}
