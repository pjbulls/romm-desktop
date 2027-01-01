pub mod types;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use reqwest::{multipart, Response, Url};
use serde::de::DeserializeOwned;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::error::{Error, Result};
use types::*;

pub const CLIENT_SLUG: &str = "romm-desktop";

/// The scopes a token needs for everything this app does. `scope_purpose` says what each is for;
/// not every one is needed by every feature or every server (see there).
///
/// Which call needs which scope was read from RomM's route guards (`protected_route` on each route,
/// and the checks some handlers make on `request.auth.scopes` themselves), as of RomM `9c7882b`.
/// RomM requires *every* scope a route lists, and gives a request only the scopes the token has
/// **and** its account still holds, so a 403 on a token that lists a scope can mean the account lacks it.
pub const REQUIRED_SCOPES: &[&str] = &["me.read", "platforms.read", "roms.read", "firmware.read", "assets.read", "assets.write", "devices.read", "devices.write", "roms.user.write"];

/// Scopes that switch on an extra and are left out of what the app asks for. `me.write` lets a token
/// change the RomM profile and create or revoke API tokens, which is a lot to hand an app for one
/// refresh button, so a missing one is never warned about; the feature says so when RomM refuses it.
pub const OPTIONAL_SCOPES: &[&str] = &["me.write"];

/// What `scope` is used for, in a few words that follow "for".
pub fn scope_purpose(scope: &str) -> Option<&'static str> {
    Some(match scope {
        // Listing platforms is also the check that a token works at all when connecting.
        "platforms.read" => "the library",
        "roms.read" => "browsing and downloading games",
        "firmware.read" => "downloading BIOS files",
        "assets.read" => "downloading saves and save states",
        "assets.write" => "uploading saves and save states",
        // Registering this computer, and every save, state or snapshot request that names it.
        "devices.write" => "registering this device and syncing saves",
        // Only the older save API (`/sync/negotiate`) asks for it; servers with snapshot sync never do.
        "devices.read" => "syncing saves with a server that has no snapshot sync",
        // Without it saves still sync, but play time is not recorded.
        "roms.user.write" => "recording play time",
        "me.read" => "the Achievements view",
        "me.write" => "refreshing RetroAchievements after a game",
        _ => return None,
    })
}

pub fn missing_scopes(granted: &[String]) -> Vec<&'static str> {
    REQUIRED_SCOPES.iter().copied().filter(|needed| !granted.iter().any(|g| g == needed)).collect()
}

pub fn normalize_pair_code(input: &str) -> String {
    input.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase()
}

fn upload_limit(bytes: u64) -> Duration {
    UPLOAD_BASE_LIMIT + Duration::from_secs(bytes / UPLOAD_MIN_RATE)
}

const RETRY_WAITS_MS: [u64; 2] = [150, 450];

/// How a request reaches the server: `Queued` takes its turn behind the other calls this client
/// (and other programs sharing the lock file) make; `Direct` goes out at once.
#[derive(Clone, Copy)]
enum Lane {
    Queued,
    Direct,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const UPLOAD_BASE_LIMIT: Duration = Duration::from_secs(60);
const UPLOAD_MIN_RATE: u64 = 50_000; // bytes per second

pub fn normalize_base_url(input: &str) -> Result<String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err(Error::msg("server URL is empty"));
    }
    let with_scheme = if s.contains("://") {
        s.to_string()
    } else {
        let probe = Url::parse(&format!("http://{s}")).map_err(|e| Error::msg(format!("invalid server URL: {e}")))?;
        let scheme = if probe.host_str().is_some_and(is_local_host) { "http" } else { "https" };
        format!("{scheme}://{s}")
    };
    Url::parse(&with_scheme).map_err(|e| Error::msg(format!("invalid server URL: {e}")))?;
    Ok(with_scheme)
}

pub fn is_local_host(host: &str) -> bool {
    fn local_v4(v: std::net::Ipv4Addr) -> bool {
        let o = v.octets();
        v.is_loopback() || v.is_private() || v.is_link_local() || v.is_unspecified() || (o[0] == 100 && (64..128).contains(&o[1]))
    }
    let h = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = h.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v) => local_v4(v),
            IpAddr::V6(v) => {
                let s = v.segments()[0];
                v.is_loopback() || v.is_unspecified() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80 || v.to_ipv4_mapped().is_some_and(local_v4)
            }
        };
    }
    !h.contains('.') || ["local", "lan", "home", "internal", "localdomain", "home.arpa", "localhost"].iter().any(|d| h.ends_with(&format!(".{d}")))
}

pub fn cleartext_warning(base_url: &str) -> Option<String> {
    let url = Url::parse(base_url).ok()?;
    if url.scheme() != "http" || url.host_str().is_some_and(is_local_host) {
        return None;
    }
    Some(format!(
        "{} is reached over plain http, so anyone between you and it can read the token and everything you sync. Use an https:// address if the server has one.",
        url.host_str().unwrap_or("This server")
    ))
}

fn status_error(status: u16, url: String, mut body: String) -> Error {
    body.truncate(body.floor_char_boundary(500));
    Error::Status { status, url, body }
}

struct UploadAnswer {
    status: u16,
    url: String,
    body: Vec<u8>,
}

impl UploadAnswer {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn check(self) -> Result<Self> {
        if self.is_success() {
            Ok(self)
        } else {
            Err(self.error())
        }
    }

    fn error(&self) -> Error {
        status_error(self.status, self.url.clone(), self.text())
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

/// How long the client waits at each stage of a request. The defaults suit a real server; the
/// tests pass much shorter ones.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// The longest the server may go quiet while it is answering.
    pub read: Duration,
    /// How long to wait for the server to start answering.
    pub header: Duration,
    /// How long an upload keeps the queue to itself before other calls may go ahead.
    pub upload_turn: Duration,
    /// How long to wait for the lock shared with other programs.
    pub process_lock: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self { read: Duration::from_secs(60), header: Duration::from_secs(60), upload_turn: Duration::from_secs(2), process_lock: Duration::from_secs(10) }
    }
}

#[derive(Clone)]
pub struct RommClient {
    http: reqwest::Client,
    upload_http: reqwest::Client,
    timeouts: Timeouts,
    base: String,
    token: Option<String>,
    gate: Arc<Mutex<()>>,
    process_lock: Option<Arc<PathBuf>>,
    caps: Arc<StdMutex<Option<(Instant, Capabilities)>>>,
    prefetched_files: PrefetchedFiles,
}

type PrefetchedFiles = Arc<StdMutex<std::collections::HashMap<i64, (Instant, Vec<RomFile>)>>>;

const CAPABILITIES_TTL: Duration = Duration::from_secs(300);

const PREFETCHED_FILES_TTL: Duration = Duration::from_secs(600);

const ROM_IDS_PER_REQUEST: usize = 100;

pub(crate) fn heartbeat_failure_is_transient(e: &Error) -> bool {
    match e {
        Error::Status { status, .. } => matches!(status, 408 | 429) || *status >= 500,
        Error::Http(e) => !e.is_decode(),
        Error::Json(_) => false,
        _ => true,
    }
}

const ROM_PAGE: i64 = 500;

#[derive(Debug, Clone, Copy)]
pub struct StateUpload<'a> {
    pub rom_id: i64,
    pub emulator: &'a str,
    pub existing_id: Option<i64>,
    pub name: &'a str,
    pub path: &'a Path,
    pub screenshot: Option<&'a Path>,
    pub device_id: Option<&'a str>,
}

fn listing_query(limit: i64, offset: i64, with_files: bool) -> Vec<(&'static str, String)> {
    vec![
        ("limit", limit.to_string()),
        ("offset", offset.to_string()),
        ("order_by", "name".into()),
        ("with_files", with_files.to_string()),
        ("with_char_index", "false".into()),
        ("with_filter_values", "false".into()),
        ("with_rom_id_index", "false".into()),
        ("with_provider_metadata", "false".into()),
    ]
}

async fn read_pages<F, Fut>(mut fetch: F, mut take: impl FnMut(Vec<Rom>, Option<i64>)) -> Result<()>
where
    F: FnMut(i64) -> Fut,
    Fut: std::future::Future<Output = Result<Page<Rom>>>,
{
    let (mut fetched, mut total): (i64, Option<i64>) = (0, None);
    loop {
        let page = fetch(fetched).await?;
        total = total.or(page.total);
        let got = page.items.len() as i64;
        fetched += got;
        take(page.items, total);
        if got < ROM_PAGE || total.is_some_and(|t| fetched >= t) {
            return Ok(());
        }
    }
}

fn build_http(accept_invalid_certs: bool, read_timeout: Option<Duration>) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .user_agent(format!("{CLIENT_SLUG}/{}", env!("CARGO_PKG_VERSION")))
        .danger_accept_invalid_certs(accept_invalid_certs)
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(60));
    if let Some(t) = read_timeout {
        b = b.read_timeout(t);
    }
    Ok(b.build()?)
}

impl RommClient {
    pub fn new(base_url: &str, token: Option<String>, accept_invalid_certs: bool) -> Result<Self> {
        Self::with_timeouts(base_url, token, accept_invalid_certs, Timeouts::default())
    }

    pub fn with_timeouts(base_url: &str, token: Option<String>, accept_invalid_certs: bool, timeouts: Timeouts) -> Result<Self> {
        Ok(Self {
            http: build_http(accept_invalid_certs, Some(timeouts.read))?,
            upload_http: build_http(accept_invalid_certs, None)?,
            timeouts,
            base: normalize_base_url(base_url)?,
            token,
            gate: Arc::new(Mutex::new(())),
            process_lock: None,
            caps: Arc::new(StdMutex::new(None)),
            prefetched_files: Arc::new(StdMutex::new(std::collections::HashMap::new())),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub fn with_process_lock(mut self, path: impl Into<PathBuf>) -> Self {
        self.process_lock = Some(Arc::new(path.into()));
        self
    }

    fn url(&self, segments: &[&str]) -> Result<Url> {
        let mut url = Url::parse(&self.base).map_err(|e| Error::msg(e.to_string()))?;
        {
            let mut p = url
                .path_segments_mut()
                .map_err(|_| Error::msg("server URL cannot be a base"))?;
            p.pop_if_empty().push("api");
            for s in segments {
                p.push(s);
            }
        }
        Ok(url)
    }

    fn authed(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        }
    }

    async fn send(&self, rb: reqwest::RequestBuilder) -> Result<Response> {
        let _turn = self.gate.lock().await;
        let _other_programs = self.process_turn().await;
        self.headers(rb).await
    }

    async fn send_upload(&self, rb: reqwest::RequestBuilder, bytes: u64) -> Result<UploadAnswer> {
        let turn = self.gate.lock().await;
        let other_programs = self.process_turn().await;
        let limit = upload_limit(bytes);
        let sending = rb.send();
        tokio::pin!(sending);
        let done = tokio::time::timeout(limit, async {
            let early = tokio::select! {
                r = &mut sending => Some(r),
                () = tokio::time::sleep(self.timeouts.upload_turn) => None,
            };
            drop((turn, other_programs));
            match early {
                Some(r) => r,
                None => sending.await,
            }
        })
        .await;
        match done {
            Ok(r) => self.read_answer(r?).await,
            Err(_) => Err(Error::msg(format!("the upload did not finish within {} seconds", limit.as_secs()))),
        }
    }

    async fn read_answer(&self, mut resp: Response) -> Result<UploadAnswer> {
        let (status, url) = (resp.status().as_u16(), resp.url().to_string());
        let mut body = Vec::new();
        loop {
            match tokio::time::timeout(self.timeouts.read, resp.chunk()).await {
                Ok(chunk) => match chunk? {
                    Some(chunk) => body.extend_from_slice(&chunk),
                    None => return Ok(UploadAnswer { status, url, body }),
                },
                Err(_) => return Err(Error::msg(format!("the server stopped in the middle of its answer to the upload (nothing came for {:?})", self.timeouts.read))),
            }
        }
    }

    async fn dispatch(&self, rb: reqwest::RequestBuilder, lane: Lane) -> Result<Response> {
        match lane {
            Lane::Queued => self.send(rb).await,
            Lane::Direct => self.headers(rb).await,
        }
    }

    async fn headers(&self, rb: reqwest::RequestBuilder) -> Result<Response> {
        match tokio::time::timeout(self.timeouts.header, rb.send()).await {
            Ok(r) => Ok(r?),
            Err(_) => Err(Error::msg(format!("the server did not answer within {} seconds", self.timeouts.header.as_secs()))),
        }
    }

    async fn process_turn(&self) -> Option<std::fs::File> {
        crate::shared::lock_file_async(self.process_lock.as_ref()?, self.timeouts.process_lock).await
    }

    async fn send_retrying(&self, rb: reqwest::RequestBuilder) -> Result<Response> {
        self.retrying(rb, Lane::Queued).await
    }

    /// Sends `rb`, trying again after a short wait when the server answers with a glitch (500,
    /// 502, 503, 504). A request whose body can't be copied (an upload) is sent once.
    async fn retrying(&self, rb: reqwest::RequestBuilder, lane: Lane) -> Result<Response> {
        let mut waits = RETRY_WAITS_MS.iter();
        loop {
            let Some(attempt) = rb.try_clone() else { return self.dispatch(rb, lane).await };
            let resp = self.dispatch(attempt, lane).await?;
            if !matches!(resp.status().as_u16(), 500 | 502 | 503 | 504) {
                return Ok(resp);
            }
            let Some(ms) = waits.next() else { return Ok(resp) };
            drop(resp);
            let jitter = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::from(d.subsec_nanos()) % 100);
            tokio::time::sleep(Duration::from_millis(ms + jitter)).await;
        }
    }

    async fn check(resp: Response) -> Result<Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let url = resp.url().to_string();
        Err(status_error(status, url, resp.text().await.unwrap_or_default()))
    }

    /// GETs `rb` with the usual retries and reads the whole body, with its content type.
    async fn get_bytes(&self, rb: reqwest::RequestBuilder, lane: Lane) -> Result<(Vec<u8>, Option<String>)> {
        let resp = Self::check(self.retrying(rb, lane).await?).await?;
        let ctype = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
        Ok((resp.bytes().await?.to_vec(), ctype))
    }

    async fn get_json<T: DeserializeOwned>(&self, segments: &[&str], query: &[(&str, String)]) -> Result<T> {
        let resp = self.send_retrying(self.authed(self.http.get(self.url(segments)?).query(query))).await?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn exchange_pair_code(base_url: &str, code: &str, accept_invalid_certs: bool) -> Result<TokenExchange> {
        let client = Self::new(base_url, None, accept_invalid_certs)?;
        let resp = client
            .headers(client.http.post(client.url(&["client-tokens", "exchange"])?).json(&serde_json::json!({ "code": normalize_pair_code(code) })))
            .await?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn heartbeat(&self) -> Result<serde_json::Value> {
        self.get_json(&["heartbeat"], &[]).await
    }

    pub async fn capabilities(&self) -> Result<Capabilities> {
        let known = self.caps.lock().ok().and_then(|g| g.clone());
        if let Some((at, c)) = &known {
            if at.elapsed() < CAPABILITIES_TTL {
                return Ok(c.clone());
            }
        }
        match self.heartbeat().await {
            Ok(v) => {
                let c = Capabilities::from_heartbeat(&v);
                if let Ok(mut g) = self.caps.lock() {
                    *g = Some((Instant::now(), c.clone()));
                }
                Ok(c)
            }
            Err(e) => match known {
                Some((_, c)) => Ok(c),
                None if heartbeat_failure_is_transient(&e) => Err(e),
                None => Ok(Capabilities::default()),
            },
        }
    }

    pub async fn platforms(&self) -> Result<Vec<Platform>> {
        self.get_json(&["platforms"], &[]).await
    }

    pub async fn roms(
        &self,
        platform_id: Option<i64>,
        search: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Page<Rom>> {
        let mut q = listing_query(limit, offset, true);
        if let Some(id) = platform_id {
            q.push(("platform_ids", id.to_string()));
        }
        if let Some(s) = search.filter(|s| !s.is_empty()) {
            q.push(("search_term", s.to_string()));
        }
        self.get_json(&["roms"], &q).await
    }

    pub async fn library(&self, progress: &mut (dyn FnMut(usize, Option<i64>) + Send)) -> Result<Vec<Rom>> {
        let mut out: Vec<Rom> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        read_pages(
            move |offset| async move {
                let mut q = listing_query(ROM_PAGE, offset, false);
                q.push(("group_by_meta_id", "true".into()));
                if offset > 0 {
                    q.push(("with_total", "false".into()));
                }
                self.get_json(&["roms"], &q).await
            },
            |rows, total| {
                out.extend(rows.into_iter().filter(|r| seen.insert(r.id)));
                progress(out.len(), total);
            },
        )
        .await?;
        Ok(out)
    }

    pub async fn rom(&self, id: i64) -> Result<Rom> {
        self.rom_as(id).await
    }

    async fn rom_as<T: serde::de::DeserializeOwned>(&self, id: i64) -> Result<T> {
        self.get_json(&["roms", &id.to_string()], &[]).await
    }

    pub async fn prefetch_rom_files(&self, ids: &[i64]) {
        if !matches!(self.capabilities().await, Ok(c) if c.snapshots) {
            return;
        }
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<i64> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        for chunk in ids.chunks(ROM_IDS_PER_REQUEST) {
            let mut q = listing_query(chunk.len() as i64, 0, true);
            q.extend(chunk.iter().map(|id| ("rom_ids", id.to_string())));
            let Ok(page) = self.get_json::<Page<Rom>>(&["roms"], &q).await else { return };
            let wanted: std::collections::HashSet<i64> = chunk.iter().copied().collect();
            if let Ok(mut held) = self.prefetched_files.lock() {
                held.retain(|_, (at, _)| at.elapsed() < PREFETCHED_FILES_TTL);
                let now = Instant::now();
                for rom in page.items.into_iter().filter(|r| wanted.contains(&r.id)) {
                    held.insert(rom.id, (now, rom.files));
                }
            }
        }
    }

    pub async fn rom_files(&self, id: i64) -> Result<Vec<RomFile>> {
        let read_ahead = self.prefetched_files.lock().ok().and_then(|mut held| held.remove(&id));
        match read_ahead {
            Some((at, files)) if at.elapsed() < PREFETCHED_FILES_TTL => Ok(files),
            _ => Ok(self.rom(id).await?.files),
        }
    }

    pub async fn rom_sizes(&self, ids: &[i64]) -> Vec<RomSize> {
        const MAX: usize = 32;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for &id in ids.iter().filter(|id| seen.insert(**id)).take(MAX) {
            if let Ok(rom) = self.rom(id).await {
                out.push(RomSize { id, bytes: rom.fs_size_bytes, multi_file: rom.has_multiple_files, unavailable: rom.no_file_reason() });
            }
        }
        out
    }

    pub async fn download_rom(
        &self,
        rom: &Rom,
        dest: &Path,
        progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
    ) -> Result<()> {
        if let Some(why) = rom.no_file_reason() {
            return Err(Error::msg(why));
        }
        let id = rom.id.to_string();
        // No `file_ids`: RomM then sends every file. Naming them all made a URL too long for its
        // nginx (414) once a folder held a couple of thousand.
        let url = self.url(&["roms", &id, "content", &rom.fs_name])?;
        self.download_url(url, dest, progress).await
    }

    pub async fn download_firmware(
        &self,
        fw: &Firmware,
        dest: &Path,
        progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
    ) -> Result<()> {
        let url = self.url(&["firmware", &fw.id.to_string(), "content", &fw.file_name])?;
        self.download_url(url, dest, progress).await
    }

    async fn download_url(&self, url: Url, dest: &Path, progress: &mut (dyn FnMut(u64, Option<u64>) + Send)) -> Result<()> {
        let resp = Self::check(self.send_retrying(self.authed(self.http.get(url))).await?).await?;
        let total = resp.content_length();
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut part = dest.as_os_str().to_owned();
        part.push(".part");
        let part = std::path::PathBuf::from(part);

        let result: Result<()> = async {
            let mut file = tokio::fs::File::create(&part).await?;
            let mut done = 0u64;
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                file.write_all(&chunk).await?;
                done += chunk.len() as u64;
                progress(done, total);
            }
            file.flush().await?;
            file.sync_all().await?;
            Ok(())
        }
        .await;

        match result {
            Ok(()) => {
                let (from, to) = (part.clone(), dest.to_path_buf());
                tokio::task::spawn_blocking(move || crate::fsio::rename_durable(&from, &to)).await.map_err(|e| Error::msg(e.to_string()))??;
                Ok(())
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(e)
            }
        }
    }

    pub async fn register_device(&self, reg: &DeviceRegistration) -> Result<Device> {
        let resp = self.send_retrying(self.authed(self.http.post(self.url(&["devices"])?).json(reg))).await?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn negotiate(&self, req: &NegotiateRequest) -> Result<NegotiateResponse> {
        let resp = self.send_retrying(self.authed(self.http.post(self.url(&["sync", "negotiate"])?).json(req))).await?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn complete_session(&self, session_id: i64, req: &CompleteRequest) -> Result<()> {
        let url = self.url(&["sync", "sessions", &session_id.to_string(), "complete"])?;
        let resp = self.send_retrying(self.authed(self.http.post(url).json(req))).await?;
        Self::check(resp).await?;
        Ok(())
    }

    fn upload_query(p: &UploadParams) -> Vec<(&'static str, String)> {
        let mut q: Vec<(&'static str, String)> = Vec::new();
        if let Some(e) = &p.emulator {
            q.push(("emulator", e.clone()));
        }
        if let Some(s) = &p.slot {
            q.push(("slot", s.clone()));
        }
        if let Some(d) = &p.device_id {
            q.push(("device_id", d.clone()));
        }
        if let Some(s) = p.session_id {
            q.push(("session_id", s.to_string()));
        }
        if let Some(h) = &p.content_hash {
            q.push(("content_hash", h.clone()));
        }
        q
    }

    /// Stores `bytes` as a save: a new one, or with an `existing` id the replacement of that one.
    /// Never retried: sending a save twice could leave two behind, and the body can't be copied.
    pub async fn store_save(&self, existing: Option<i64>, p: &UploadParams, bytes: Vec<u8>) -> Result<Save> {
        let mut q = Self::upload_query(p);
        let rb = match existing {
            Some(id) => self.upload_http.put(self.url(&["saves", &id.to_string()])?),
            None => {
                q.push(("rom_id", p.rom_id.to_string()));
                q.push(("overwrite", "false".into()));
                q.push(("autocleanup", "true".into()));
                q.push(("autocleanup_limit", "10".into()));
                self.upload_http.post(self.url(&["saves"])?)
            }
        };
        let size = bytes.len() as u64;
        let part = multipart::Part::bytes(bytes).file_name(p.file_name.clone());
        let form = multipart::Form::new().part("saveFile", part);
        self.send_upload(self.authed(rb.query(&q).multipart(form)), size).await?.check()?.json()
    }

    fn server_relative(&self, path: &str) -> Result<Url> {
        let rel = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
        Url::parse(&format!("{}{}", self.base, rel)).map_err(|e| Error::msg(e.to_string()))
    }

    /// A cover, badge or other file the server hosts. These are fetched many at a time, so they
    /// go straight out rather than taking a turn in the queue the sync calls share.
    pub async fn fetch_asset(&self, path: &str) -> Result<(Vec<u8>, Option<String>)> {
        self.get_bytes(self.authed(self.http.get(self.server_relative(path)?)), Lane::Direct).await
    }

    pub async fn channels(&self, rom_file_ids: &[i64]) -> Result<Vec<Channel>> {
        let q: Vec<(&str, String)> = rom_file_ids.iter().map(|id| ("rom_file_id", id.to_string())).collect();
        self.get_json(&["channels"], &q).await
    }

    pub async fn snapshot(&self, id: i64, device_id: &str, hold: bool) -> Result<Snapshot> {
        let mut q = vec![("device_id", device_id.to_string())];
        if hold {
            q.push(("hold", "true".into()));
        }
        self.get_json(&["snapshots", &id.to_string()], &q).await
    }

    pub async fn push_snapshot(&self, device_id: &str, manifest: &Manifest, save: Option<(String, Vec<u8>)>) -> Result<PushOutcome> {
        let json = serde_json::to_string(manifest)?;
        let mut size = json.len() as u64;
        let mut form = multipart::Form::new().part("manifest", multipart::Part::text(json).mime_str("application/json").map_err(Error::Http)?);
        if let Some((name, bytes)) = save {
            size += bytes.len() as u64;
            form = form.part("save", multipart::Part::bytes(bytes).file_name(name).mime_str("application/octet-stream").map_err(Error::Http)?);
        }
        let url = self.url(&["snapshots"])?;
        let answer = self.send_upload(self.authed(self.upload_http.post(url).query(&[("device_id", device_id)]).multipart(form)), size).await?;
        let status = answer.status;
        match status {
            200 | 201 => Ok(PushOutcome::Written { snapshot: answer.json()?, created: status == 201 }),
            409 => {
                let conflict: PushConflict = answer.json().unwrap_or_default();
                Ok(if conflict.hardcore_downgrade { PushOutcome::HardcoreDowngrade } else { PushOutcome::Conflict(Box::new(conflict)) })
            }
            400 | 404 => {
                let body = answer.text();
                if status == 400 {
                    #[derive(serde::Deserialize)]
                    struct Missing {
                        #[serde(default)]
                        missing: Vec<String>,
                    }
                    if let Some(m) = serde_json::from_str::<Missing>(&body).ok().filter(|m| !m.missing.is_empty()) {
                        return Ok(PushOutcome::Missing(m.missing));
                    }
                } else if body.contains("Parent snapshot not found") {
                    return Ok(PushOutcome::ParentMissing);
                }
                Err(Error::Status { status, url: answer.url, body: body.chars().take(500).collect() })
            }
            _ if answer.is_success() => Err(Error::msg(format!("unexpected answer {status} to a snapshot push"))),
            _ => Err(answer.error()),
        }
    }

    pub async fn download_snapshot_save(&self, download_path: &str) -> Result<Vec<u8>> {
        let rb = self.authed(self.http.get(self.server_relative(download_path)?));
        Ok(self.get_bytes(rb, Lane::Queued).await?.0)
    }

    pub async fn ingest_play_sessions(&self, device_id: &str, sessions: &[PlaySession]) -> Result<()> {
        let body = serde_json::json!({ "device_id": device_id, "sessions": sessions });
        let resp = self.send(self.authed(self.http.post(self.url(&["play-sessions"])?).json(&body))).await?;
        Self::check(resp).await?;
        Ok(())
    }

    pub async fn list_states(&self, rom_id: i64) -> Result<Vec<StateInfo>> {
        self.get_json(&["states"], &[("rom_id", rom_id.to_string())]).await
    }

    pub async fn upload_state(&self, up: &StateUpload<'_>) -> Result<StateInfo> {
        let StateUpload { rom_id, emulator, existing_id, name, path, screenshot, device_id } = *up;
        async fn file_part(path: &Path, name: &str) -> Result<multipart::Part> {
            let file = tokio::fs::File::open(path).await?;
            let len = file.metadata().await?.len();
            let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
            Ok(multipart::Part::stream_with_length(body, len).file_name(name.to_string()))
        }
        let mut size = tokio::fs::metadata(path).await?.len();
        let mut form = multipart::Form::new().part("stateFile", file_part(path, name).await?);
        if let Some(png) = screenshot {
            let shot_name = format!("{name}.png");
            size += tokio::fs::metadata(png).await?.len();
            form = form.part("screenshotFile", file_part(png, &shot_name).await?);
        }
        let rb = match existing_id {
            Some(id) => self.upload_http.put(self.url(&["states", &id.to_string()])?),
            None => self
                .upload_http
                .post(self.url(&["states"])?)
                .query(&[("rom_id", rom_id.to_string()), ("emulator", emulator.to_string())]),
        };
        let rb = match device_id {
            Some(d) => rb.query(&[("device_id", d)]),
            None => rb,
        };
        let answer = self.send_upload(self.authed(rb.multipart(form)), size).await?;
        answer.check()?.json()
    }

    pub async fn download_state(
        &self,
        id: i64,
        dest: &Path,
        progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
    ) -> Result<()> {
        let url = self.url(&["states", &id.to_string(), "content"])?;
        self.download_url(url, dest, progress).await
    }

    pub async fn me(&self) -> Result<Me> {
        self.get_json(&["users", "me"], &[]).await
    }

    pub async fn rom_ra(&self, id: i64) -> Result<RomRa> {
        self.rom_as(id).await
    }

    pub async fn refresh_ra(&self, user_id: i64, incremental: bool) -> Result<()> {
        let url = self.url(&["users", &user_id.to_string(), "ra", "refresh"])?;
        let resp = self.send(self.authed(self.http.post(url).json(&serde_json::json!({ "incremental": incremental })))).await?;
        Self::check(resp).await?;
        Ok(())
    }

    pub async fn save(&self, id: i64) -> Result<Save> {
        self.get_json(&["saves", &id.to_string()], &[]).await
    }

    /// Fetches a save's bytes without telling RomM that this device now holds it: that is
    /// [`Self::confirm_download`], once they are on disk.
    pub async fn download_save(&self, save_id: i64, device_id: &str, session_id: i64) -> Result<Vec<u8>> {
        let q = [
            ("device_id", device_id.to_string()),
            ("session_id", session_id.to_string()),
            ("optimistic", "false".to_string()),
        ];
        let url = self.url(&["saves", &save_id.to_string(), "content"])?;
        Ok(self.get_bytes(self.authed(self.http.get(url).query(&q)), Lane::Queued).await?.0)
    }

    /// Records that this device holds the save. RomM keeps `content_hash` as what both sides last
    /// agreed on when it matches its own; a server too old to know the field ignores it.
    pub async fn confirm_download(&self, save_id: i64, device_id: &str, content_hash: &str) -> Result<()> {
        let url = self.url(&["saves", &save_id.to_string(), "downloaded"])?;
        let body = serde_json::json!({ "device_id": device_id, "content_hash": content_hash });
        let resp = self.send_retrying(self.authed(self.http.post(url).json(&body))).await?;
        Self::check(resp).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_code_is_letters_and_digits_in_upper_case() {
        assert_eq!(normalize_pair_code(" 1234-5678 "), "12345678");
        assert_eq!(normalize_pair_code("ab cd"), "ABCD");
        assert_eq!(normalize_pair_code("12345678"), "12345678");
    }

    fn granted(scopes: &[&str]) -> Vec<String> {
        scopes.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_token_with_every_scope_lacks_none() {
        assert!(missing_scopes(&granted(REQUIRED_SCOPES)).is_empty());
    }

    #[test]
    fn extra_scopes_are_harmless_and_missing_ones_are_named_in_the_required_order() {
        let mut have: Vec<&str> = REQUIRED_SCOPES.iter().copied().filter(|s| *s != "assets.write" && *s != "me.read").collect();
        have.push("me.write");
        assert_eq!(missing_scopes(&granted(&have)), ["me.read", "assets.write"]);
    }

    #[test]
    fn every_scope_the_app_names_says_what_it_is_for_and_none_is_both_required_and_optional() {
        for s in REQUIRED_SCOPES.iter().chain(OPTIONAL_SCOPES) {
            assert!(scope_purpose(s).is_some_and(|p| !p.is_empty()), "{s} has no purpose");
        }
        assert!(OPTIONAL_SCOPES.iter().all(|o| !REQUIRED_SCOPES.contains(o)));
        assert_eq!(scope_purpose("users.write"), None, "a scope the app never uses is not described");
    }

    #[test]
    fn a_token_with_no_scopes_lacks_them_all() {
        assert_eq!(missing_scopes(&[]), REQUIRED_SCOPES);
    }

    #[test]
    fn normalizes_urls() {
        assert_eq!(normalize_base_url("192.168.1.10:8080").unwrap(), "http://192.168.1.10:8080");
        assert_eq!(normalize_base_url("https://romm.example.com/").unwrap(), "https://romm.example.com");
        assert!(normalize_base_url("  ").is_err());
    }

    #[test]
    fn a_bare_address_gets_https_unless_it_is_on_the_users_own_network() {
        for public in ["romm.example.com", "romm.example.com:8443", "romm.example.com/romm", "8.8.8.8:8080", "[2001:db8::1]:8080", "100.63.0.1", "172.32.0.1", "romm.local.example.com"] {
            assert!(normalize_base_url(public).unwrap().starts_with("https://"), "{public}");
        }
        for local in [
            "192.168.1.10:8080", "10.0.0.5", "172.16.3.4", "127.0.0.1:8080", "localhost:8080", "[::1]:8080", "[fd00::5]:80", "[fe80::1]:80",
            "100.64.0.9:8080", "100.127.255.1", "169.254.1.1", "romm", "nas:8080", "romm.local", "romm.lan:8080", "ROMM.Home.Arpa", "romm.internal", "romm.", "[::ffff:192.168.1.1]:80",
        ] {
            assert!(normalize_base_url(local).unwrap().starts_with("http://"), "{local}");
        }
    }

    #[test]
    fn a_scheme_that_was_typed_is_never_changed() {
        assert_eq!(normalize_base_url("http://romm.example.com").unwrap(), "http://romm.example.com");
        assert_eq!(normalize_base_url("https://192.168.1.10:8080/").unwrap(), "https://192.168.1.10:8080");
        assert!(normalize_base_url("exa mple.com").is_err());
    }

    #[test]
    fn plain_http_to_somewhere_that_is_not_local_is_warned_about_but_nothing_else_is() {
        let w = cleartext_warning("http://romm.example.com").expect("a public host over http");
        assert!(w.contains("romm.example.com") && w.contains("https://"), "{w}");
        assert!(cleartext_warning("https://romm.example.com").is_none());
        assert!(cleartext_warning("http://192.168.1.10:8080").is_none());
        assert!(cleartext_warning("http://romm.lan").is_none());
        assert!(cleartext_warning("not a url").is_none());
    }

    #[test]
    fn an_upload_may_take_longer_the_bigger_it_is() {
        assert_eq!(upload_limit(0), UPLOAD_BASE_LIMIT);
        assert_eq!(upload_limit(5_000_000), UPLOAD_BASE_LIMIT + Duration::from_secs(100));
        assert!(upload_limit(512 << 20) > Duration::from_secs(2 * 3600));
    }

    #[test]
    fn encodes_path_segments() {
        let c = RommClient::new("http://h", None, false).unwrap();
        let u = c.url(&["roms", "1", "content", "Zelda: A Link/Between #1.zip"]).unwrap();
        assert!(u.as_str().ends_with("/api/roms/1/content/Zelda:%20A%20Link%2FBetween%20%231.zip"), "{u}");
    }

    #[test]
    fn keeps_base_path_prefix() {
        let c = RommClient::new("https://example.com/romm", None, false).unwrap();
        assert_eq!(c.url(&["platforms"]).unwrap().as_str(), "https://example.com/romm/api/platforms");
    }
}
