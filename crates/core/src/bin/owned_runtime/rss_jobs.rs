//! Standalone RSS subscriptions, manual or opt-in timed refresh, and MDM rule review.
//! Automatic queueing defaults off. A separate opt-in may retrieve a matching same-host
//! .torrent's metadata and save it waiting; payloads and trackers must never start here.
use super::{Core, Profile, wire};
use mdm_core::rss::{self, Article, Feed, Parsed, Rule};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read as _},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;
use url::Url;

const STORE: &str = "rss-subscriptions-v1.json";
const LIMIT: u64 = 1 << 20;
const MAX_FEEDS: usize = 16;
const MAX_ARTICLES: usize = 20;
const MAX_LINK: usize = 2048;

type Reply = Result<Parsed, &'static str>;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    feed: Feed,
    rule: wire::RssRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    minutes: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    arrivals: Vec<String>,
    #[serde(default, skip_serializing_if = "disabled")]
    auto_queue: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attempted: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    queued: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    next: u64,
    subscriptions: Vec<Subscription>,
}
pub(super) struct Rss {
    data: PathBuf,
    state: State,
    work: Option<Work>,
    capture: Option<Capture>,
}
struct Work {
    id: u64,
    automatic: bool,
    stop: oneshot::Sender<()>,
    result: mpsc::Receiver<Reply>,
}

struct Capture {
    feed: u64,
    article: String,
    source: Url,
    stop: oneshot::Sender<()>,
    done: mpsc::Receiver<Result<Vec<u8>, &'static str>>,
}
fn disabled(f: &bool) -> bool {
    !*f
}
fn positive(rule: &wire::RssRule) -> bool {
    !rule.include.trim().is_empty() || !rule.episodes.trim().is_empty()
}
fn candidate_source(s: &Subscription, a: &Article) -> Option<Url> {
    if !s.auto_queue
        || s.minutes.is_none()
        || !positive(&s.rule)
        || !s.arrivals.contains(&a.id)
        || !rule_from(&s.rule).takes(&a.title).unwrap_or(false)
    {
        return None;
    }
    // Same HTTPS origin and an ordinary absolute, unsigned-looking path only. Do not
    // follow link/magnet schemes, redirects, a CDN host, proxy or authentication.
    let feed = public_url(&s.feed.url)?;
    let metadata = public_url(&a.torrent)?;
    (feed.host_str() == metadata.host_str()
        && metadata.path().to_ascii_lowercase().ends_with(".torrent")
        && metadata.query().is_none())
    .then_some(metadata)
}
fn valid_markers(ids: &[String]) -> bool {
    ids.len() <= MAX_ARTICLES * 2
        && ids
            .iter()
            .all(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn valid_minutes(n: Option<u16>) -> bool {
    n.is_none_or(|n| (15..=720).contains(&n))
}
fn due(s: &Subscription, now: i64) -> bool {
    if now < 0 {
        return false;
    }
    s.minutes.is_some_and(|m| {
        s.last_attempt
            .is_some_and(|at| at >= 0 && now.saturating_sub(at) >= i64::from(m) * 60)
    })
}
fn evaluate_arrivals(s: &mut Subscription, fresh: &[Article]) {
    let rule = rule_from(&s.rule);
    let recent = fresh
        .iter()
        .filter(|a| !a.torrent.is_empty() && rule.takes(&a.title).unwrap_or(false))
        .map(|a| a.id.clone())
        .collect::<Vec<_>>();
    for id in recent {
        if !s.arrivals.contains(&id) {
            s.arrivals.push(id);
        }
    }
    s.arrivals
        .retain(|id| s.feed.articles.iter().any(|a| &a.id == id));
    s.arrivals.truncate(MAX_ARTICLES);
}
fn trim_markers(ids: &mut Vec<String>) {
    let mut seen = HashSet::new();
    ids.reverse();
    ids.retain(|s| seen.insert(s.clone()));
    ids.truncate(MAX_ARTICLES * 2);
    ids.reverse();
}
fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn public_url(raw: &str) -> Option<Url> {
    mdm_tools::owned_media::public_page(raw).filter(|u| u.as_str().len() <= MAX_LINK)
}
fn valid_rule(rule: &wire::RssRule) -> bool {
    let patterns = [&rule.include, &rule.exclude];
    if patterns
        .iter()
        .any(|s| s.len() > 160 || s.chars().any(char::is_control))
        || rule.episodes.len() > 60
        || rule.episodes.chars().any(char::is_control)
        || !rss::episodes_ok(&rule.episodes)
    {
        return false;
    }
    !rule.regex
        || patterns.into_iter().all(|s| {
            regex::RegexBuilder::new(s)
                .case_insensitive(true)
                .size_limit(1 << 20)
                .build()
                .is_ok()
        })
}
fn rule_from(settings: &wire::RssRule) -> Rule {
    let mut r = Rule::new(1, "Fucha review");
    r.must = settings.include.clone();
    r.must_not = settings.exclude.clone();
    r.regex = settings.regex;
    r.episodes = settings.episodes.clone();
    r
}
fn accept_link(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_LINK || raw.chars().any(char::is_control) {
        return None;
    }
    if raw
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("magnet:?"))
    {
        let u = Url::parse(raw).ok()?;
        if u.scheme() == "magnet"
            && u.path().is_empty()
            && u.query_pairs()
                .any(|(k, v)| k == "xt" && v.starts_with("urn:btih:"))
        {
            return (u.as_str().len() <= MAX_LINK).then(|| u.into());
        }
        return None;
    }
    public_url(raw)
        .filter(|u| u.path().to_ascii_lowercase().ends_with(".torrent"))
        .map(Into::into)
}
fn text(src: &str, n: usize) -> String {
    src.chars().filter(|c| !c.is_control()).take(n).collect()
}
fn sanitize(parsed: Parsed) -> Parsed {
    let mut seen = HashSet::new();
    let articles = parsed
        .articles
        .into_iter()
        .filter_map(|article| {
            let id = mdm_engine::verify::sha256_hex(article.id.as_bytes());
            if !seen.insert(id.clone()) {
                return None;
            }
            let title = text(&article.title, 160);
            if title.trim().is_empty() {
                return None;
            }
            Some(Article {
                id,
                title,
                torrent: accept_link(&article.torrent).unwrap_or_default(),
                page: String::new(),
                date: text(&article.date, 80),
                size: article.size,
            })
        })
        .take(MAX_ARTICLES)
        .collect();
    Parsed {
        title: text(&parsed.title, 120),
        articles,
    }
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

impl State {
    fn load(data: &Path) -> io::Result<Self> {
        let p = data.join(STORE);
        let Some(m) = super::profile::regular_or_missing(&p)? else {
            return Ok(Self {
                version: 1,
                next: 1,
                subscriptions: Vec::new(),
            });
        };
        if m.len() > LIMIT {
            return Err(bad());
        }
        let mut bytes = Vec::new();
        fs::File::open(p)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(bad());
        }
        let this: State = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let mut ids = HashSet::new();
        if this.version != 1
            || this.next == 0
            || this.subscriptions.len() > MAX_FEEDS
            || this.subscriptions.iter().any(|s| {
                let f = &s.feed;
                f.id == 0
                    || f.id >= this.next
                    || !ids.insert(f.id)
                    || !public_url(&f.url).is_some_and(|u| u.as_str() == f.url)
                    || f.articles.len() > MAX_ARTICLES
                    || f.seen.len() > 1000
                    || !valid_rule(&s.rule)
                    || !valid_minutes(s.minutes)
                    || !valid_markers(&s.queued)
                    || !valid_markers(&s.attempted)
                    || (s.auto_queue && (s.minutes.is_none() || !positive(&s.rule)))
                    || s.last_attempt.is_some_and(|t| t < 0)
                    || (s.minutes.is_some() && s.last_attempt.is_none())
                    || s.arrivals.len() > MAX_ARTICLES
                    || s.arrivals
                        .iter()
                        .any(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
                    || f.articles.iter().any(|a| {
                        !a.torrent.is_empty()
                            && !accept_link(&a.torrent).is_some_and(|u| u == a.torrent)
                    })
            })
        {
            return Err(bad());
        }
        Ok(this)
    }
    fn save(&self, data: &Path) -> io::Result<()> {
        let p = data.join(STORE);
        super::profile::regular_or_missing(&p)?;
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() as u64 > LIMIT {
            return Err(bad());
        }
        mdm_ipc::private_write(&p, &bytes)
    }
}

impl Rss {
    pub(super) fn open(p: &Profile) -> io::Result<Self> {
        Ok(Self {
            data: p.data.clone(),
            state: State::load(&p.data)?,
            work: None,
            capture: None,
        })
    }
    fn update(&mut self, state: State) -> Value {
        if state.save(&self.data).is_err() {
            return super::fail("rss-store");
        }
        self.state = state;
        json!({"saved":true})
    }
    pub(super) fn subscribe(&mut self, raw: &str) -> Value {
        let Some(url) = public_url(raw) else {
            return super::fail("rss-url");
        };
        if self
            .state
            .subscriptions
            .iter()
            .any(|s| s.feed.url == url.as_str())
        {
            return super::fail("rss-duplicate");
        }
        if self.state.subscriptions.len() >= MAX_FEEDS {
            return super::fail("rss-limit");
        }
        let mut next = self.state.clone();
        let id = next.next;
        let Some(n) = id.checked_add(1) else {
            return super::fail("rss-limit");
        };
        next.next = n;
        next.subscriptions.push(Subscription {
            feed: Feed {
                id,
                url: url.into(),
                ..Default::default()
            },
            rule: Default::default(),
            minutes: None,
            last_attempt: None,
            arrivals: Vec::new(),
            auto_queue: false,
            attempted: Vec::new(),
            queued: Vec::new(),
        });
        self.update(next)
    }
    pub(super) fn remove(&mut self, id: u64) -> Value {
        if self.work.as_ref().is_some_and(|w| w.id == id)
            || self.capture.as_ref().is_some_and(|w| w.feed == id)
        {
            return super::fail("rss-busy");
        }
        let mut next = self.state.clone();
        next.subscriptions.retain(|s| s.feed.id != id);
        if next.subscriptions.len() == self.state.subscriptions.len() {
            return super::fail("rss-missing");
        }
        self.update(next)
    }
    pub(super) fn rule(&mut self, req: wire::RssRuleSave) -> Value {
        if !valid_rule(&req.rule) {
            return super::fail("rss-rule");
        }
        let mut next = self.state.clone();
        let Some(s) = next
            .subscriptions
            .iter_mut()
            .find(|s| s.feed.id == req.feed)
        else {
            return super::fail("rss-missing");
        };
        if s.rule != req.rule {
            // Changed filters are prospective: never enqueue old queued candidates.
            s.attempted.extend(s.arrivals.iter().cloned());
            trim_markers(&mut s.attempted);
        }
        s.rule = req.rule;
        if !positive(&s.rule) {
            s.auto_queue = false;
        }
        let saved = self.update(next);
        if saved["saved"] == true && self.capture.as_ref().is_some_and(|c| c.feed == req.feed) {
            self.cancel_capture();
        }
        saved
    }
    pub(super) fn set_automation(&mut self, update: wire::RssAutomation) -> Value {
        if !valid_minutes(update.minutes) {
            return super::fail("rss-interval");
        }
        let mut candidate = self.state.clone();
        let Some(feed) = candidate
            .subscriptions
            .iter_mut()
            .find(|s| s.feed.id == update.feed)
        else {
            return super::fail("rss-missing");
        };
        if update.auto_queue && (update.minutes.is_none() || !positive(&feed.rule)) {
            return super::fail("rss-auto-rule");
        }
        if feed.auto_queue != update.auto_queue {
            // No retroactive download or insertion, even if it matched previously.
            feed.attempted.extend(feed.arrivals.iter().cloned());
            trim_markers(&mut feed.attempted);
        }
        feed.auto_queue = update.auto_queue;
        feed.minutes = update.minutes;
        // Start the interval on explicit consent; no initial immediate request.
        feed.last_attempt = update.minutes.map(|_| now());
        let reply = self.update(candidate);
        if reply["saved"] == true
            && !update.auto_queue
            && self.capture.as_ref().is_some_and(|c| c.feed == update.feed)
        {
            self.cancel_capture();
        }
        if reply["saved"] == true
            && update.minutes.is_none()
            && self
                .work
                .as_ref()
                .is_some_and(|w| w.id == update.feed && w.automatic)
        {
            self.cancel();
        }
        reply
    }
    pub(super) fn snapshot(&self) -> Value {
        let subscriptions:Vec<_>=self.state.subscriptions.iter().map(|s| {
            let f=&s.feed;
            let r=rule_from(&s.rule);
            let host=public_url(&f.url).as_ref().and_then(|u|u.host_str()).unwrap_or("RSS").to_owned();
            let entries:Vec<_>=f.articles.iter().map(|a|json!({"title":a.title,"date":a.date,"link":a.torrent,
                "matches":r.takes(&a.title).unwrap_or(false),"unread_match":s.arrivals.contains(&a.id),"automatically_queued":s.queued.contains(&a.id)})).collect();
            json!({"id":f.id,"name":if f.title.is_empty(){host.clone()}else{f.title.clone()},"host":host,
                "fetched":f.fetched.is_some(),"minutes":s.minutes,"auto_queue":s.auto_queue,"error":f.error,"rule":s.rule,"articles":entries})
        }).collect();
        json!({"busy":self.work.as_ref().map(|w|w.id),"feeds":subscriptions})
    }
    pub(super) fn timed_refresh(&mut self, core: &Core) {
        if self.work.is_some() || self.capture.is_some() || !super::media_tools::direct_route(core)
        {
            return;
        }
        if let Some(id) = self
            .state
            .subscriptions
            .iter()
            .filter(|s| due(s, now()))
            .min_by_key(|s| s.last_attempt)
            .map(|s| s.feed.id)
        {
            let _ = self.start_refresh(id, core, true);
        }
    }
    pub(super) fn refresh(&mut self, id: u64, core: &Core) -> Value {
        self.start_refresh(id, core, false)
    }
    fn start_refresh(&mut self, id: u64, core: &Core, automatic: bool) -> Value {
        if self.work.is_some() {
            return super::fail("rss-busy");
        }
        if !super::media_tools::direct_route(core) {
            return super::fail("rss-direct");
        }
        if self.capture.is_some() {
            return super::fail("rss-busy");
        }
        let Some(url) = self
            .state
            .subscriptions
            .iter()
            .find(|s| s.feed.id == id)
            .and_then(|s| public_url(&s.feed.url))
        else {
            return super::fail("rss-missing");
        };
        // Persist the attempt before any DNS. A restart or failed response never
        // produces a burst of retries during the chosen interval.
        let mut checkpoint = self.state.clone();
        if let Some(s) = checkpoint
            .subscriptions
            .iter_mut()
            .find(|s| s.feed.id == id && s.minutes.is_some())
        {
            s.last_attempt = Some(now());
            if checkpoint.save(&self.data).is_err() {
                return super::fail("rss-store");
            }
            self.state = checkpoint;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let (stop, mut cancelled) = oneshot::channel();
        core.rt.spawn(async move {
            let result = tokio::select! {
                biased;
                _=&mut cancelled=>return,
                reply=fetch(url,LIMIT)=>reply.and_then(|bytes| {
                    let xml=std::str::from_utf8(&bytes).map_err(|_|"rss-xml")?;
                    rss::parse(xml).map(sanitize).map_err(|_|"rss-xml")
                }),
            };
            let _ = tx.send(result);
        });
        self.work = Some(Work {
            id,
            automatic,
            stop,
            result: rx,
        });
        json!({"pending":true})
    }
    pub(super) fn timed_capture(&mut self, core: &Core) -> io::Result<()> {
        if self.work.is_some() || self.capture.is_some() || !super::media_tools::direct_route(core)
        {
            return Ok(());
        }
        let item = self.state.subscriptions.iter().find_map(|s| {
            s.feed
                .articles
                .iter()
                .filter(|a| !s.attempted.contains(&a.id))
                .find_map(|a| candidate_source(s, a).map(|url| (s.feed.id, a.id.clone(), url)))
        });
        let Some((feed, article, source)) = item else {
            return Ok(());
        };
        let mut next = self.state.clone();
        let s = next
            .subscriptions
            .iter_mut()
            .find(|entry| entry.feed.id == feed)
            .ok_or_else(bad)?;
        s.attempted.push(article.clone());
        trim_markers(&mut s.attempted);
        // At most one attempt even after a failure, stop or restart; never fetch bytes
        // if the checkpoint cannot be written. Other candidates wait for the next tick.
        next.save(&self.data)?;
        self.state = next;
        let (stop, mut cancel) = oneshot::channel();
        let (tx, done) = mpsc::sync_channel(1);
        let url = source.clone();
        core.rt.spawn(async move {
            let result = tokio::select! {
                biased;
                _=&mut cancel=>return,
                reply=fetch(url,1024*1024)=>reply,
            };
            let _ = tx.send(result);
        });
        self.capture = Some(Capture {
            feed,
            article,
            source,
            stop,
            done,
        });
        Ok(())
    }
    pub(super) fn capture_result(
        &mut self,
        insert: impl FnOnce(Vec<u8>) -> bool,
    ) -> io::Result<()> {
        let Some(capture) = &self.capture else {
            return Ok(());
        };
        let bytes = match capture.done.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(_) => Err("rss-torrent-not-available"),
        };
        let item = self.capture.take().expect("capture response available");
        if let Ok(data) = bytes {
            let mut draft = self.state.clone();
            if let Some(s) = draft
                .subscriptions
                .iter_mut()
                .find(|s| s.feed.id == item.feed)
            {
                let still_approved = s
                    .feed
                    .articles
                    .iter()
                    .find(|a| a.id == item.article)
                    .and_then(|a| candidate_source(s, a))
                    .as_ref()
                    == Some(&item.source);
                if still_approved && insert(data) {
                    s.queued.push(item.article);
                    trim_markers(&mut s.queued);
                    draft.save(&self.data)?;
                    self.state = draft;
                }
            }
        }
        Ok(())
    }
    fn cancel_capture(&mut self) {
        if let Some(work) = self.capture.take() {
            let _ = work.stop.send(());
        }
    }
    pub(super) fn cancel(&mut self) {
        self.cancel_capture();
        if let Some(work) = self.work.take() {
            let _ = work.stop.send(());
        }
    }
    pub(super) fn tick(&mut self) -> io::Result<()> {
        let Some(work) = self.work.as_ref() else {
            return Ok(());
        };
        let reply = match work.result.try_recv() {
            Ok(x) => x,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(_) => Err("rss-fetch"),
        };
        let (id, automatic) = (work.id, work.automatic);
        self.work = None;
        self.apply(id, reply, automatic)
    }
    fn apply(&mut self, id: u64, reply: Reply, automatic: bool) -> io::Result<()> {
        let mut next = self.state.clone();
        let Some(subscription) = next.subscriptions.iter_mut().find(|s| s.feed.id == id) else {
            return Ok(());
        };
        match reply {
            Ok(doc) => {
                let recent = subscription.feed.take(doc, now());
                subscription.feed.articles.truncate(MAX_ARTICLES);
                subscription.feed.seen.truncate(MAX_ARTICLES * 2);
                if automatic && subscription.minutes.is_some() {
                    evaluate_arrivals(subscription, &recent);
                } else {
                    evaluate_arrivals(subscription, &[]);
                }
            }
            Err(code) => {
                subscription.feed.error = Some(code.into());
            }
        }
        next.save(&self.data)?;
        self.state = next;
        Ok(())
    }
}
fn public_ipv4(addr: Ipv4Addr) -> bool {
    let [a, b, c, _] = addr.octets();
    // Conservative ordinary public unicast only. No non-v4, link local, LAN, reserved,
    // documentation, carrier NAT, benchmark, loopback or special service networks.
    a != 0
        && a < 224
        && a != 10
        && a != 127
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 169 && b == 254)
        && !(a == 172 && (16..=31).contains(&b))
        && !(a == 192 && (b == 168 || b == 0 || b == 88))
        && !(a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
        && !(a == 203 && b == 0 && c == 113)
}
pub(super) async fn fetch(url: Url, limit: u64) -> Result<Vec<u8>, &'static str> {
    let host = url.domain().ok_or("rss-url")?.to_owned();
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        let ips = tokio::net::lookup_host((host.as_str(), 443))
            .await
            .map_err(|_| "rss-fetch")?;
        let mut pinned: Vec<SocketAddr> = ips
            .filter(|a| matches!(a.ip(),IpAddr::V4(ip) if public_ipv4(ip)))
            .take(12)
            .collect();
        pinned.sort_unstable();
        pinned.dedup();
        if pinned.is_empty() {
            return Err("rss-public-ip");
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .resolve_to_addrs(&host, &pinned)
            .http1_only()
            .connect_timeout(Duration::from_secs(6))
            .build()
            .map_err(|_| "rss-fetch")?;
        let mut answer = client
            .get(url)
            .header(reqwest::header::USER_AGENT, "Fucha RSS")
            .send()
            .await
            .map_err(|_| "rss-fetch")?;
        if !answer.status().is_success() {
            return Err("rss-fetch");
        }
        if answer.content_length().is_some_and(|n| n > limit) {
            return Err("rss-size");
        }
        let mut bytes = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(|_| "rss-fetch")? {
            if (bytes.len() as u64).saturating_add(part.len() as u64) > limit {
                return Err("rss-size");
            }
            bytes.extend_from_slice(&part);
        }
        Ok(bytes)
    })
    .await;
    result.unwrap_or(Err("rss-timeout"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_route_filter_rejects_non_public_destinations() {
        for addr in [
            "127.0.0.1",
            "10.0.0.1",
            "100.64.2.1",
            "169.254.169.254",
            "172.20.0.1",
            "192.168.1.2",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.1.1.1",
        ] {
            assert!(!public_ipv4(addr.parse().unwrap()), "{addr}");
        }
        assert!(public_ipv4(Ipv4Addr::new(93, 184, 215, 14)));
    }
    #[test]
    fn timed_options_are_opt_in_and_only_stage_later_matches() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let mut r = Rss {
            data: base.clone(),
            state: State::load(&base).unwrap(),
            work: None,
            capture: None,
        };
        r.subscribe("https://media.example.org/rss.xml");
        assert!(!due(&r.state.subscriptions[0], 100));
        assert_eq!(
            r.set_automation(wire::RssAutomation {
                feed: 1,
                minutes: Some(1),
                auto_queue: false,
            })["code"],
            "rss-interval"
        );
        assert_eq!(
            r.set_automation(wire::RssAutomation {
                feed: 1,
                minutes: Some(30),
                auto_queue: false
            })["saved"],
            true
        );
        let at = r.state.subscriptions[0].last_attempt.unwrap();
        assert!(!due(&r.state.subscriptions[0], at + 1799));
        assert!(due(&r.state.subscriptions[0], at + 1800));
        assert!(!due(&r.state.subscriptions[0], at - 200));
        let sample = |id: &str| {
            sanitize(Parsed {
                title: "Fixture".into(),
                articles: vec![Article {
                    id: id.into(),
                    title: "Fixture announcement".into(),
                    torrent: "https://media.example.org/a.torrent".into(),
                    ..Default::default()
                }],
            })
        };
        r.apply(1, Ok(sample("old")), true).unwrap();
        assert!(r.state.subscriptions[0].arrivals.is_empty());
        r.apply(1, Ok(sample("new")), true).unwrap();
        assert_eq!(r.state.subscriptions[0].arrivals.len(), 1);
        assert!(r.work.is_none());
        assert!(r.snapshot()["feeds"][0]["articles"][0]["unread_match"] == true);
        r.set_automation(wire::RssAutomation {
            feed: 1,
            minutes: None,
            auto_queue: false,
        });
        assert!(!due(
            &State::load(&base).unwrap().subscriptions[0],
            at + 14400
        ));
    }
    #[test]
    fn enabled_queue_only_commits_verified_same_origin_waiting_candidates() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let mut r = Rss {
            data: base.clone(),
            state: State::load(&base).unwrap(),
            work: None,
            capture: None,
        };
        r.subscribe("https://media.example.org/rss.xml");
        let opt = wire::RssAutomation {
            feed: 1,
            minutes: Some(30),
            auto_queue: true,
        };
        assert_eq!(r.set_automation(opt.clone())["code"], "rss-auto-rule");
        r.rule(wire::RssRuleSave {
            feed: 1,
            rule: wire::RssRule {
                include: "Lantern".into(),
                ..Default::default()
            },
        });
        r.set_automation(opt);
        let article = |id: &str, link: &str| Article {
            id: id.to_owned(),
            title: "Lantern".into(),
            torrent: link.into(),
            ..Default::default()
        };
        let rss = |items| {
            sanitize(Parsed {
                title: "Fixtures".into(),
                articles: items,
            })
        };
        r.apply(
            1,
            Ok(rss(vec![article(
                "initial",
                "https://media.example.org/b.torrent",
            )])),
            true,
        )
        .unwrap();
        r.apply(
            1,
            Ok(rss(vec![
                article("same", "https://media.example.org/a.torrent"),
                article("cross", "https://other.example.org/a.torrent"),
                article("query", "https://media.example.org/a.torrent?bad=1"),
            ])),
            true,
        )
        .unwrap();
        let s = &r.state.subscriptions[0];
        let got: Vec<_> = s
            .feed
            .articles
            .iter()
            .filter_map(|a| candidate_source(s, a).map(|u| (a.id.clone(), u)))
            .collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.as_str(), "https://media.example.org/a.torrent");
        let (article, source) = got[0].clone();
        let (stop, _) = oneshot::channel();
        let (tx, done) = mpsc::sync_channel(1);
        r.capture = Some(Capture {
            feed: 1,
            article: article.clone(),
            source: source.clone(),
            stop,
            done,
        });
        tx.send(Ok(b"fixture metadata only".to_vec())).unwrap();
        r.capture_result(|bytes| bytes == b"fixture metadata only")
            .unwrap();
        assert_eq!(
            State::load(&base).unwrap().subscriptions[0].queued,
            [article.clone()]
        );
        let (stop, _) = oneshot::channel();
        let (tx, done) = mpsc::sync_channel(1);
        r.capture = Some(Capture {
            feed: 1,
            article,
            source,
            stop,
            done,
        });
        r.set_automation(wire::RssAutomation {
            feed: 1,
            minutes: Some(30),
            auto_queue: false,
        });
        assert!(tx.send(Ok(Vec::new())).is_err());
        r.capture_result(|_| panic!("disabled configuration must not enqueue"))
            .unwrap();
    }
    #[test]
    fn cached_rss_and_atom_items_dedup_and_never_start_transport() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let mut r = Rss {
            data: base.clone(),
            state: State::load(&base).unwrap(),
            work: None,
            capture: None,
        };
        assert_eq!(
            r.subscribe("https://media.example.org/feed.xml")["saved"],
            true
        );
        assert!(r.work.is_none());
        let xml = r#"<rss version="2.0"><channel><title>Local fixture</title>
<item><title>Lantern 1x1</title><guid>item-a</guid><enclosure url="https://media.example.org/a.torrent" type="application/x-bittorrent"/></item>
<item><title>Unselected</title><guid>item-b</guid><enclosure url="https://127.0.0.1/b.torrent" type="application/x-bittorrent"/></item>
<item><title>Duplicate</title><guid>item-a</guid></item></channel></rss>"#;
        let parsed = sanitize(rss::parse(xml).unwrap());
        r.apply(1, Ok(parsed), false).unwrap();
        assert_eq!(
            r.rule(wire::RssRuleSave {
                feed: 1,
                rule: wire::RssRule {
                    include: "lantern".into(),
                    ..Default::default()
                }
            })["saved"],
            true
        );
        let s = r.snapshot();
        assert_eq!(s["feeds"][0]["articles"].as_array().unwrap().len(), 2);
        assert_eq!(s["feeds"][0]["articles"][0]["matches"], true);
        assert_eq!(s["feeds"][0]["articles"][1]["link"], "");
        assert_eq!(
            State::load(&base).unwrap().subscriptions[0]
                .feed
                .articles
                .len(),
            2
        );
        assert!(r.work.is_none());
        assert!(rss::parse(r#"<!DOCTYPE r [<!ENTITY x "x">]><r>&x;</r>"#).is_err());
    }
}
