pub mod server;
pub mod dispatch;
pub mod types;
pub mod domains;
pub mod cookie_params;
pub(crate) mod util;

#[cfg(test)]
mod partial_document_tests;

#[cfg(test)]
mod partial_document_ws_tests;

pub use server::{
    start, start_with_full_options, start_with_full_serve_options, start_with_host,
    start_with_host_and_security, start_with_options,
    start_with_serve_options_and_limit, start_with_serve_options_and_platform,
    start_with_serve_options_limit_and_ready_file,
    DEFAULT_MAX_CONNECTIONS, NOOPENER_WINDOWS_AS_EVENTS, save_shared_profile,
};
#[cfg(feature = "render")]
pub use domains::page::{raw_screencast_frames_waiting, take_raw_screencast_frame};
#[cfg(feature = "render")]
pub use obscura_render::VideoLayer;
