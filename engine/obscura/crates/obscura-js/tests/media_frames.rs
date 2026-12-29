//! rbrowser: a removed frame's players end with it.
use obscura_dom::parse_html;
use obscura_js::media::{set_media_backend, MediaBackend, MediaPlayer, MediaSourceBuffers};
use obscura_js::{frame::FrameRealm, runtime::ObscuraJsRuntime};
use std::sync::{atomic::{AtomicI32, Ordering}, Arc};

static LIVE: AtomicI32 = AtomicI32::new(0);

struct Source;
impl Drop for Source {
    fn drop(&mut self) { LIVE.fetch_sub(1, Ordering::SeqCst); }
}
impl MediaSourceBuffers for Source {
    fn add(&self, _: &str) -> Result<u32, String> { Ok(1) }
    fn append(&self, _: u32, _: &[u8]) -> Result<Vec<(f64, f64)>, String> { Ok(Vec::new()) }
    fn remove(&self, _: u32, _: f64, _: f64) -> Vec<(f64, f64)> { Vec::new() }
    fn abort(&self, _: u32) {}
    fn set_timestamp_offset(&self, _: u32, _: f64) {}
    fn end_of_stream(&self, _: bool) {}
    fn player(&self) -> Result<Arc<dyn MediaPlayer>, String> { Err("none".into()) }
}
struct Backend;
impl MediaBackend for Backend {
    fn can_play_type(&self, _: &str) -> &'static str { "probably" }
    fn open(&self, _: Vec<u8>, _: &str) -> Result<Arc<dyn MediaPlayer>, String> { Err("none".into()) }
    fn media_source(&self) -> Arc<dyn MediaSourceBuffers> { LIVE.fetch_add(1, Ordering::SeqCst); Arc::new(Source) }
}

#[tokio::test(flavor = "current_thread")]
async fn removing_a_frame_closes_its_players_only() {
    assert!(set_media_backend(Box::new(Backend)));
    let mut page = ObscuraJsRuntime::new();
    page.set_dom(parse_html("<html><body></body></html>"));
    page.set_url("https://parent.example/");
    page.run_page_init();
    let attach = "(() => { const v = document.createElement('video'); document.body.append(v); v.src = URL.createObjectURL(new MediaSource()); v.load(); })()";
    page.evaluate(attach).unwrap();
    let in_page = LIVE.load(Ordering::SeqCst);
    assert!(in_page > 0);
    let frame = FrameRealm::new(&mut page, 1, 0, "https://child.example/", "<html><body></body></html>").unwrap();
    frame.execute_script(&mut page, attach).unwrap();
    assert!(LIVE.load(Ordering::SeqCst) > in_page);
    page.forget_frame_state(1);
    assert_eq!(LIVE.load(Ordering::SeqCst), in_page);
    // Script of the removed frame opens no new one.
    let _ = frame.execute_script(&mut page, attach);
    assert_eq!(LIVE.load(Ordering::SeqCst), in_page);
}
