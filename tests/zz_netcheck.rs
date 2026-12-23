// Manual helper (ignored): NETCHECK_URLS=<file of urls> cargo test --release --test zz_netcheck -- --ignored --nocapture
// Fetches each URL as a top-level navigation through the engine's HTTP client, prints status or error and time.
use obscura_net::ObscuraHttpClient;

#[test]
#[ignore]
fn netcheck() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let list = std::fs::read_to_string(std::env::var("NETCHECK_URLS").unwrap()).unwrap();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        let url = url::Url::parse(line.trim()).unwrap();
        rt.block_on(async {
            let client = ObscuraHttpClient::new();
            let ua = std::env::var("NETCHECK_UA").unwrap_or_else(|_| "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36".into());
            client.set_user_agent(&ua).await;
            let t = std::time::Instant::now();
            match client.fetch_navigation_request(&url, "GET", None, None, None).await {
                Ok(r) => println!("{url} -> {} {} bytes final={} {:.1}s", r.status, r.body.len(), r.url, t.elapsed().as_secs_f32()),
                Err(e) => println!("{url} -> ERR {e} {:.1}s", t.elapsed().as_secs_f32()),
            }
        });
    }
}

// Plain reqwest with the curl header set, h1 or h2 (NETCHECK_H1=1), to bisect engine vs transport.
#[test]
#[ignore]
fn rawcheck() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let list = std::fs::read_to_string(std::env::var("NETCHECK_URLS").unwrap()).unwrap();
    let h1 = std::env::var("NETCHECK_H1").is_ok();
    let few = std::env::var("NETCHECK_FEW").is_ok();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        rt.block_on(async {
            let mut b = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(20));
            if h1 { b = b.http1_only(); }
            let c = b.build().unwrap();
            let mut req = c.get(line.trim()).header("user-agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36");
            if !few {
                for (k, v) in [("sec-ch-ua", "\"Not:A-Brand\";v=\"99\", \"Google Chrome\";v=\"145\", \"Chromium\";v=\"145\""), ("sec-ch-ua-mobile", "?0"), ("sec-ch-ua-platform", "\"Windows\""), ("upgrade-insecure-requests", "1"),
                    ("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"), ("sec-fetch-site", "none"), ("sec-fetch-mode", "navigate"), ("sec-fetch-user", "?1"), ("sec-fetch-dest", "document"), ("accept-language", "en-US,en;q=0.9"), ("accept-encoding", "gzip, deflate, br")] {
                    req = req.header(k, v);
                }
            }
            let t = std::time::Instant::now();
            match req.send().await {
                Ok(r) => println!("{line} -> {} {:?} {:.1}s", r.status(), r.version(), t.elapsed().as_secs_f32()),
                Err(e) => println!("{line} -> ERR {:?} {:.1}s", e, t.elapsed().as_secs_f32()),
            }
        });
    }
}
