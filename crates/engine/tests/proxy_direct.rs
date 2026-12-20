#![allow(unsafe_code)] // This integration-test binary has one test; the guard restores its process environment.

use std::{
    ffi::OsString,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

use mdm_engine::{Destination, Download, Options, Proxy, Request};

async fn http_stub() -> (SocketAddr, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            });
        }
    });
    (addr, hits, task)
}

struct ProxyEnvironment(Vec<(&'static str, Option<OsString>)>);

impl ProxyEnvironment {
    fn set(proxy: SocketAddr) -> Self {
        let keys = [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ];
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        let value = format!("http://{proxy}");
        for key in &keys[..6] {
            // This test binary contains one test; its process environment is not shared with
            // another test process, and the guard restores it below.
            unsafe { std::env::set_var(key, &value) };
        }
        for key in &keys[6..] {
            unsafe { std::env::remove_var(key) };
        }
        Self(saved)
    }
}

impl Drop for ProxyEnvironment {
    fn drop(&mut self) {
        for (key, value) in self.0.drain(..) {
            unsafe {
                if let Some(value) = value {
                    std::env::set_var(key, value);
                } else {
                    std::env::remove_var(key);
                }
            }
        }
    }
}

fn request(url: &str, dir: &std::path::Path) -> Request {
    Request {
        url: url.parse().unwrap(),
        headers: Default::default(),
        dest: Destination::Dir(dir.to_owned()),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn direct_ignores_environment_proxy_and_manual_uses_local_proxy() {
    let (target, target_hits, target_task) = http_stub().await;
    let (proxy, proxy_hits, proxy_task) = http_stub().await;
    let _environment = ProxyEnvironment::set(proxy);
    let dir = tempfile::tempdir().unwrap();

    let direct_url = format!("http://{target}/direct.bin");
    let direct = Download::start(
        request(&direct_url, dir.path()),
        Options {
            proxy: Proxy::None,
            ..Options::default()
        },
    );
    direct.wait().await.unwrap();
    assert_eq!(std::fs::read(dir.path().join("direct.bin")).unwrap(), b"ok");
    assert_eq!(target_hits.load(Ordering::SeqCst), 1);
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 0);

    let manual_url = "http://owned.invalid/manual.bin";
    let manual = Download::start(
        request(manual_url, dir.path()),
        Options {
            proxy: Proxy::Manual {
                url: format!("http://{proxy}"),
                login: None,
                http: true,
                https: false,
            },
            ..Options::default()
        },
    );
    manual.wait().await.unwrap();
    assert_eq!(std::fs::read(dir.path().join("manual.bin")).unwrap(), b"ok");
    assert_eq!(target_hits.load(Ordering::SeqCst), 1);
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

    target_task.abort();
    proxy_task.abort();
}
