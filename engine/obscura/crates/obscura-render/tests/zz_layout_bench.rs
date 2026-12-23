#![cfg(feature = "paint")]
//! Manual layout benchmark (ignored): BENCH_HTML=<file> prepares the page BENCH_RUNS times at
//! 1280x800 with no network and prints each duration. Use pages with their CSS inlined.

#[test]
#[ignore]
fn layout_bench() {
    let path = std::env::var("BENCH_HTML").unwrap();
    let runs: usize = std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let html = std::fs::read_to_string(&path).unwrap();
    let tree = obscura_dom::parse_html(&html);
    println!("nodes {}", tree.len());
    for _ in 0..runs {
        let mut cache = obscura_render::RenderResourceCache::with_loader(|_: &str| None);
        let start = std::time::Instant::now();
        let prepared = obscura_render::prepare_dom(&tree, (1280.0, 800.0), Some("https://bench.test/"), &mut cache);
        println!("prepare {:?} ok={}", start.elapsed(), prepared.is_some());
    }
}
