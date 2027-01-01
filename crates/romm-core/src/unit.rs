use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr;

use serde::{Deserialize, Serialize};
use sigil_sys as ffi;

use crate::saves;

pub fn content_hash(bytes: &[u8]) -> String {
    zip_content_hash(bytes).unwrap_or_else(|| saves::md5_bytes(bytes))
}

fn zip_content_hash(bytes: &[u8]) -> Option<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut entries: Vec<(String, String)> = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).ok()?;
        let name = f.name().ok()?.into_owned();
        if name.ends_with('/') {
            continue;
        }
        entries.push((name, saves::md5_reader(&mut f).ok()?));
    }
    entries.sort();
    let lines: Vec<String> = entries.into_iter().map(|(n, h)| format!("{n}:{h}")).collect();
    Some(saves::md5_bytes(lines.join("\n").as_bytes()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub title_id: String,
    #[serde(default)]
    pub raw_serial: String,
    #[serde(default)]
    pub save_id: String,
    #[serde(default)]
    pub features: u32,
    #[serde(default)]
    pub n64_header: String,
    #[serde(default)]
    pub n64_md5: String,
    #[serde(default)]
    pub n64_md5_n64: String,
    /// Xbox: the XBE certificate's signature key (32 hex digits), needed to move a save between emulators.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub xbox_signature_key: String,
}

pub fn needs_game_id(sigil_platform: &str) -> bool {
    matches!(sigil_platform, "psp" | "psx" | "ps2" | "gamecube" | "wii" | "3ds" | "psvita" | "wiiu" | "ps3" | "switch" | "xbox360")
}

impl Identity {
    pub fn has_id(&self) -> bool {
        !self.title_id.is_empty() || !self.save_id.is_empty()
    }
}

pub fn platform_slug(romm_slug: &str) -> String {
    match romm_slug {
        "new-nintendo-3ds" | "n3ds" => "3ds",
        "ngc" | "gc" => "gamecube",
        "dc" => "dreamcast",
        "sfam" => "snes",
        "vita" => "psvita",
        other => other,
    }
    .to_string()
}

fn put(dst: &mut [c_char], s: &str) {
    let n = s.len().min(dst.len() - 1);
    for (d, b) in dst.iter_mut().zip(s.as_bytes()[..n].iter()) {
        *d = *b as c_char;
    }
    dst[n] = 0;
}

fn get(src: &[c_char]) -> String {
    let raw = unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<u8>(), src.len()) };
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

#[cfg(unix)]
fn path_cstring(p: &Path) -> Option<CString> {
    use std::os::unix::ffi::OsStrExt;
    CString::new(p.as_os_str().as_bytes()).ok()
}
#[cfg(not(unix))]
fn path_cstring(p: &Path) -> Option<CString> {
    CString::new(p.to_str()?).ok()
}

fn platform_enum(slug: &str) -> ffi::sigil_platform {
    match CString::new(slug) {
        Ok(c) if !slug.is_empty() => unsafe { ffi::sigil_platform_from_slug(c.as_ptr()) },
        _ => ffi::SIGIL_PLATFORM_AUTO,
    }
}

/// Sigil reads a PS3 game's title id from its `PARAM.SFO`, and the file a folder dump is launched on is
/// `EBOOT.BIN`, an encrypted executable that holds no id. So for that launch file Sigil is handed the
/// `PARAM.SFO` beside it (`PS3_GAME/PARAM.SFO` on a disc dump, next to `USRDIR` on an installed package).
fn identity_source(launch: PathBuf, platform: &str) -> PathBuf {
    let is_eboot = launch.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("EBOOT.BIN"));
    if platform != "ps3" || !is_eboot {
        return launch;
    }
    for dir in launch.ancestors().skip(1).take(3) {
        let sfo = std::fs::read_dir(dir).ok().and_then(|rd| {
            rd.filter_map(|e| e.ok())
                .find(|e| e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case("PARAM.SFO")) && e.path().is_file())
                .map(|e| e.path())
        });
        if let Some(sfo) = sfo {
            return sfo;
        }
    }
    launch
}

pub fn identify(rom: &Path, romm_platform: &str) -> Identity {
    identify_with_keys(rom, romm_platform, None)
}

/// `prod_keys` is a Switch emulator's `prod.keys`. An XCI, and some NSPs, can only be read with it.
pub fn identify_with_keys(rom: &Path, romm_platform: &str, prod_keys: Option<&Path>) -> Identity {
    let platform = platform_slug(romm_platform);
    let mut id = Identity { source: rom.to_string_lossy().into_owned(), platform: platform.clone(), ..Default::default() };
    let Some(path) = path_cstring(&identity_source(resolve_playlist(rom), &platform)) else { return id };

    let mut opts: ffi::sigil_options = unsafe { std::mem::zeroed() };
    opts.struct_version = 1; // SIGIL_OPTIONS_V1
    opts.flags = 1; // SIGIL_FLAG_FILENAME_FALLBACK
    let prod_keys = prod_keys.and_then(path_cstring);
    let mut support: ffi::sigil_support = unsafe { std::mem::zeroed() };
    support.struct_version = 1; // SIGIL_SUPPORT_V1
    if let Some(keys) = &prod_keys {
        support.switch_prod_keys_path = keys.as_ptr();
        opts.support = &support;
    }
    let mut out: ffi::sigil_result = unsafe { std::mem::zeroed() };
    out.struct_version = ffi::SIGIL_RESULT_V7;
    let rc = unsafe { ffi::sigil_extract_from_path(path.as_ptr(), platform_enum(&platform), &opts, &mut out) };
    if rc != ffi::SIGIL_OK {
        tracing::debug!("sigil could not identify {}: {}", rom.display(), strerror(rc));
        return id;
    }
    id.title_id = get(&out.title_id);
    id.raw_serial = get(&out.raw_serial);
    id.save_id = get(&out.save_id);
    id.features = out.features;
    id.n64_header = get(&out.n64_header);
    id.n64_md5 = get(&out.n64_md5);
    id.n64_md5_n64 = get(&out.n64_md5_n64);
    id.xbox_signature_key = get(&out.xbox_signature_key);
    id
}

pub fn is_playlist(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u"))
}

pub fn resolve_playlist(p: &Path) -> PathBuf {
    if !is_playlist(p) {
        return p.to_path_buf();
    }
    let Ok(bytes) = std::fs::read(p) else { return p.to_path_buf() };
    let text = String::from_utf8_lossy(&bytes);
    let first = text.trim_start_matches('\u{feff}').lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'));
    let Some(line) = first else { return p.to_path_buf() };
    let dir = p.parent().unwrap_or(Path::new(""));
    let as_written = dir.join(line);
    if as_written.is_file() {
        return as_written;
    }
    let portable = dir.join(line.replace('\\', "/"));
    if portable.is_file() {
        return portable;
    }
    p.to_path_buf()
}

pub fn is_cue_sheet(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cue"))
}

fn cue_token<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let s = rest.trim_start_matches([' ', '\t']);
    let (tok, after) = if let Some(q) = s.strip_prefix('"') {
        let end = q.find('"').unwrap_or(q.len());
        (&q[..end], q.get(end + 1..).unwrap_or(""))
    } else {
        let end = s.find([' ', '\t']).unwrap_or(s.len());
        (&s[..end], &s[end..])
    };
    *rest = after;
    (!tok.is_empty()).then_some(tok)
}

pub fn resolve_cue_sheet(p: &Path) -> PathBuf {
    if !is_cue_sheet(p) {
        return p.to_path_buf();
    }
    let Ok(bytes) = std::fs::read(p) else { return p.to_path_buf() };
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(64 * 1024)]).into_owned();
    let mut file: Option<String> = None;
    let mut data: Option<String> = None;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let mut rest = line;
        let Some(word) = cue_token(&mut rest) else { continue };
        if word.eq_ignore_ascii_case("FILE") {
            file = cue_token(&mut rest).map(str::to_owned);
        } else if word.eq_ignore_ascii_case("TRACK") && file.is_some() {
            let _number = cue_token(&mut rest);
            if cue_token(&mut rest).is_some_and(|t| t.as_bytes().get(..4).is_some_and(|b| b.eq_ignore_ascii_case(b"MODE"))) {
                data = file.clone();
                break;
            }
        }
    }
    let Some(name) = data else { return p.to_path_buf() };
    let dir = p.parent().unwrap_or(Path::new(""));
    for candidate in [dir.join(&name), dir.join(name.replace('\\', "/"))] {
        if candidate.is_file() {
            return candidate;
        }
    }
    p.to_path_buf()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub layout: String,
    pub platform: String,
    pub root: PathBuf,
    pub options: Vec<(String, String)>,
    /// The folder that stands in for the layout's `sdmc/`, when the emulator is set to keep its SD card elsewhere.
    pub sd_card: Option<PathBuf>,
    /// The user whose saves to take, on a layout that keeps them per user.
    pub profile: Option<String>,
    /// Parts of the layout the emulator is set to keep outside its data folder.
    pub moved: Vec<Moved>,
    /// The memory cards this game uses, where the layout's own names don't say.
    pub cards: Cards,
}

/// Which memory cards a game uses, for an emulator whose settings or saves have to be read to know.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cards {
    /// The content name to give Sigil in place of the game's, for a card the emulator named its own way.
    pub content_name: Option<String>,
    /// What this game uses instead of the emulator's usual cards. What was synced from one card says nothing
    /// about another, so this is part of where the save lives.
    pub own: Vec<String>,
    /// Why the card the game uses can't be told, in words for the user. Its saves are then left alone.
    pub unclear: Option<String>,
}

/// The layout's `prefix/`, which is really `folder/sub/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub prefix: &'static str,
    pub folder: PathBuf,
    pub sub: &'static str,
}

impl Route {
    pub fn state_key(&self) -> String {
        let key = format!("{}|{}|{}", self.platform, self.layout, self.root.to_string_lossy());
        let folders = self.sd_card.iter().chain(self.moved.iter().map(|m| &m.folder)).map(|d| d.to_string_lossy().into_owned());
        std::iter::once(key).chain(folders).chain(self.profile.clone()).chain(self.cards.own.iter().cloned()).collect::<Vec<_>>().join("|")
    }

    /// Whether the saves are somewhere other than the root's own tree for one user, or on cards of the game's own.
    pub fn is_relocated(&self) -> bool {
        self.sd_card.is_some() || self.profile.is_some() || !self.moved.is_empty() || !self.cards.own.is_empty()
    }

    /// A folder the emulator is set to keep part of its saves in, if it isn't there.
    pub fn missing_moved_folder(&self) -> Option<&Path> {
        self.moved.iter().map(|m| m.folder.as_path()).find(|d| !d.is_dir())
    }

    /// The configured SD card folder, if it isn't there (a drive that isn't plugged in).
    pub fn missing_sd_card(&self) -> Option<&Path> {
        self.sd_card.as_deref().filter(|d| !d.is_dir())
    }
}

/// Where the file `rel` of a save root is, with `sd_card` standing in for `sdmc/`.
pub(crate) fn file_in(root: &Path, sd_card: Option<&Path>, rel: &str) -> PathBuf {
    match (sd_card, rel.strip_prefix("sdmc/")) {
        (Some(dir), Some(rest)) => dir.join(rest),
        (Some(dir), None) if rel == "sdmc" => dir.to_path_buf(),
        _ => root.join(rel),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Single,
    Multi,
    Folder,
}

#[derive(Debug, Clone)]
pub struct Unit {
    pub artifact: String,
    pub shape: Shape,
    pub data: Vec<u8>,
    pub content_hash: String,
    pub identity_hash: String,
    pub changed: bool,
    pub state: Vec<u8>,
    pub restore_again: bool,
}

impl Unit {
    pub fn extension(&self) -> String {
        Path::new(&self.artifact).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Restored {
    pub state: Vec<u8>,
    pub hardcore_marker: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    Conflict,
    NoSpace,
    Damaged,
    Ambiguous,
    NoTarget,
    Exists,
    Region,
    Uncollected,
    UnsupportedFormat,
    Io,
    Other,
}

#[derive(Debug, Clone)]
pub struct UnitError {
    pub code: i32,
    pub kind: ErrorKind,
    pub message: String,
    pub problem: String,
    pub blocks_short: u32,
}

impl UnitError {
    fn from_code(code: c_int, problem: String, blocks_short: u32) -> Self {
        let kind = match code {
            ffi::SIGIL_ERR_NOT_FOUND => ErrorKind::NotFound,
            ffi::SIGIL_ERR_CONFLICT => ErrorKind::Conflict,
            ffi::SIGIL_ERR_NO_SPACE => ErrorKind::NoSpace,
            ffi::SIGIL_ERR_DAMAGED => ErrorKind::Damaged,
            ffi::SIGIL_ERR_AMBIGUOUS => ErrorKind::Ambiguous,
            ffi::SIGIL_ERR_NO_TARGET => ErrorKind::NoTarget,
            ffi::SIGIL_ERR_EXISTS => ErrorKind::Exists,
            ffi::SIGIL_ERR_REGION => ErrorKind::Region,
            ffi::SIGIL_ERR_UNCOLLECTED => ErrorKind::Uncollected,
            ffi::SIGIL_ERR_UNSUPPORTED_FORMAT => ErrorKind::UnsupportedFormat,
            ffi::SIGIL_ERR_IO => ErrorKind::Io,
            _ => ErrorKind::Other,
        };
        UnitError { code, kind, message: strerror(code), problem, blocks_short }
    }

    pub fn is_not_found(&self) -> bool {
        self.kind == ErrorKind::NotFound
    }
}

impl std::fmt::Display for UnitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let p = self.problem.replace('\n', ", ");
        match self.kind {
            ErrorKind::NoSpace if self.blocks_short > 0 => {
                write!(f, "the save doesn't fit on the memory card ({} blocks short): {p}", self.blocks_short)
            }
            ErrorKind::NoSpace => write!(f, "the save doesn't fit on the memory card: {p}"),
            ErrorKind::Ambiguous => {
                write!(f, "can't tell which file is the emulator's memory card (set it in the emulator's settings): {p}")
            }
            ErrorKind::Damaged => write!(f, "a save file is damaged, so nothing was changed: {p}"),
            ErrorKind::NoTarget => write!(f, "the emulator has no place for part of this save: {p}"),
            ErrorKind::Exists => write!(f, "restoring would overwrite another game's save: {p}"),
            _ if self.problem.is_empty() => write!(f, "{}", self.message),
            _ => write!(f, "{}: {p}", self.message),
        }
    }
}

impl std::error::Error for UnitError {}

impl From<UnitError> for crate::error::Error {
    fn from(e: UnitError) -> Self {
        crate::error::Error::msg(e.to_string())
    }
}

fn strerror(code: c_int) -> String {
    let p = unsafe { ffi::sigil_strerror(code) };
    if p.is_null() {
        return format!("sigil error {code}");
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

const SUBDIR_LIST_DEPTH: u32 = 12;
const BASE_SEARCH_DEPTH: u32 = 5;
const PATH_BUF: usize = 4096;

fn layout_subdirs(layout: &CStr) -> Vec<String> {
    let mut out: [*const c_char; 16] = [ptr::null(); 16];
    let n = unsafe { ffi::sigil_save_layout_subdirs(layout.as_ptr(), out.as_mut_ptr(), out.len()) };
    out.iter().take(n.min(16)).filter(|p| !p.is_null()).map(|p| unsafe { CStr::from_ptr(*p) }.to_string_lossy().into_owned()).collect()
}

fn layout_top(layout: &CStr) -> Option<String> {
    let p = unsafe { ffi::sigil_save_layout_top(layout.as_ptr()) };
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn save_base(layout: &CStr, path: &Path) -> (PathBuf, Option<String>) {
    let Some(p) = path_cstring(path) else { return (path.to_path_buf(), None) };
    let mut base = vec![0 as c_char; PATH_BUF];
    let mut profile = vec![0 as c_char; ffi::SIGIL_PROFILE_ID_MAX];
    let rc = unsafe {
        ffi::sigil_save_base(layout.as_ptr(), p.as_ptr(), base.as_mut_ptr(), base.len(), profile.as_mut_ptr(), profile.len())
    };
    if rc != ffi::SIGIL_OK {
        return (path.to_path_buf(), None);
    }
    let prof = get(&profile);
    (PathBuf::from(get(&base)), (!prof.is_empty()).then_some(prof))
}

fn is_dir(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

fn bases_below(root: &Path, top: &str) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, depth: u32, top: &str, out: &mut Vec<String>) {
        if depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut dirs: Vec<_> = rd.flatten().filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).collect();
        dirs.sort_by_key(|e| e.file_name());
        for e in dirs {
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            if name == top {
                if !rel.is_empty() {
                    out.push(rel.to_string());
                }
            } else {
                let next = if rel.is_empty() { name } else { format!("{rel}/{name}") };
                walk(&e.path(), &next, depth - 1, top, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", BASE_SEARCH_DEPTH, top, &mut out);
    out
}

/// Lists the files under `dir`. With `empty_folders` a folder holding nothing is listed too, its path ending in '/',
/// as Sigil's own folder reader does for layouts with profiles. Returns whether `dir` was read and holds nothing.
fn list_recursive(dir: &Path, rel: &str, depth: u32, empty_folders: bool, out: &mut Vec<String>) -> bool {
    if depth == 0 {
        return false;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let empty = entries.is_empty();
    for e in entries {
        let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
        let rel_path = format!("{rel}/{name}");
        let Ok(meta) = std::fs::metadata(e.path()) else { continue };
        if meta.is_file() {
            out.push(rel_path);
        } else if meta.is_dir() && list_recursive(&e.path(), &rel_path, depth - 1, empty_folders, out) && empty_folders {
            out.push(format!("{rel_path}/"));
        }
    }
    empty
}

fn list_save_root(fs: &FsCtx, layout: &CStr) -> Vec<String> {
    let root = fs.root.as_path();
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut names: Vec<String> = rd
            .flatten()
            .filter(|e| std::fs::metadata(e.path()).map(|m| m.is_file()).unwrap_or(false))
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        names.sort();
        out.extend(names);
    }
    let top = layout_top(layout);
    let mut bases = vec![String::new()];
    if let Some(top) = &top {
        if fs.moved.is_empty() && !is_dir(&fs.path(top)) {
            let found = bases_below(root, top);
            if !found.is_empty() {
                bases = found;
            }
        }
    }
    for base in &bases {
        for sub in layout_subdirs(layout) {
            let rel = if base.is_empty() { sub.clone() } else { format!("{base}/{sub}") };
            list_recursive(&fs.path(&rel), &rel, SUBDIR_LIST_DEPTH, top.is_some(), &mut out);
        }
    }
    out
}

struct FsCtx {
    root: PathBuf,
    sd_card: Option<PathBuf>,
    moved: Vec<Moved>,
}

impl FsCtx {
    fn path(&self, rel: &str) -> PathBuf {
        for m in &self.moved {
            match rel.strip_prefix(m.prefix) {
                Some("") => return m.folder.join(m.sub),
                Some(rest) if rest.starts_with('/') => return m.folder.join(m.sub).join(&rest[1..]),
                _ => {}
            }
        }
        file_in(&self.root, self.sd_card.as_deref(), rel)
    }
}

unsafe extern "C" fn open_cb(ctx: *mut c_void, rel: *const c_char) -> *mut ffi::sigil_io {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let ctx = &*(ctx as *const FsCtx);
        let rel = CStr::from_ptr(rel).to_str().ok()?;
        let path = path_cstring(&ctx.path(rel))?;
        Some(ffi::sigil_io_open_file(path.as_ptr()))
    }));
    match r {
        Ok(Some(io)) => io,
        _ => ptr::null_mut(),
    }
}

unsafe extern "C" fn write_cb(ctx: *mut c_void, rel: *const c_char, data: *const u8, len: usize) -> c_int {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let ctx = &*(ctx as *const FsCtx);
        let rel = CStr::from_ptr(rel).to_str().ok()?;
        let bytes: &[u8] = if len == 0 { &[] } else { std::slice::from_raw_parts(data, len) };
        crate::fsio::write_atomic(&ctx.path(rel), bytes).ok()
    }));
    if matches!(r, Ok(Some(()))) {
        0
    } else {
        -1
    }
}

unsafe extern "C" fn remove_cb(ctx: *mut c_void, rel: *const c_char) -> c_int {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let ctx = &*(ctx as *const FsCtx);
        let rel = CStr::from_ptr(rel).to_str().ok()?;
        let path = ctx.path(rel.trim_end_matches('/'));
        let res = if rel.ends_with('/') { std::fs::remove_dir(&path) } else { std::fs::remove_file(&path) };
        res.ok()
    }));
    if matches!(r, Ok(Some(()))) {
        0
    } else {
        -1
    }
}

unsafe extern "C" fn make_dir_cb(ctx: *mut c_void, rel: *const c_char) -> c_int {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let ctx = &*(ctx as *const FsCtx);
        let rel = CStr::from_ptr(rel).to_str().ok()?;
        std::fs::create_dir_all(ctx.path(rel)).ok()
    }));
    if matches!(r, Ok(Some(()))) {
        0
    } else {
        -1
    }
}

struct Call {
    _layout: CString,
    _platform: CString,
    _content: CString,
    _root: CString,
    _profile: Option<CString>,
    _opt_strings: Vec<CString>,
    opts: Vec<ffi::sigil_save_option>,
    listing: Vec<CString>,
    listing_ptrs: Vec<*const c_char>,
    _claimed: Vec<CString>,
    claimed_ptrs: Vec<*const c_char>,
    result: Box<ffi::sigil_result>,
    fs: Box<FsCtx>,
    state: Vec<u8>,
    layout_ptr: *const c_char,
    platform_ptr: *const c_char,
    content_ptr: *const c_char,
    root_ptr: *const c_char,
    profile_ptr: *const c_char,
}

impl Call {
    fn new(route: &Route, id: &Identity, content_name: &str, state: Option<&[u8]>, claimed: &[String]) -> Option<Call> {
        let layout = CString::new(route.layout.as_str()).ok()?;
        let platform = CString::new(route.platform.as_str()).ok()?;
        let content = CString::new(route.cards.content_name.as_deref().unwrap_or(content_name)).ok()?;

        let (root, implied_profile) = save_base(&layout, &route.root);
        let root_c = path_cstring(&root)?;
        let fs = Box::new(FsCtx { root, sd_card: route.sd_card.clone(), moved: route.moved.clone() });
        let listing: Vec<CString> = list_save_root(&fs, &layout).into_iter().filter_map(|p| CString::new(p).ok()).collect();
        let mut listing_ptrs: Vec<*const c_char> = listing.iter().map(|c| c.as_ptr()).collect();
        listing_ptrs.push(ptr::null());

        let mut opt_strings = Vec::new();
        let mut opts = Vec::new();
        for (k, v) in &route.options {
            let (k, v) = (CString::new(k.as_str()).ok()?, CString::new(v.as_str()).ok()?);
            opts.push(ffi::sigil_save_option { key: k.as_ptr(), value: v.as_ptr() });
            opt_strings.push(k);
            opt_strings.push(v);
        }

        let claimed_c: Vec<CString> = claimed.iter().filter_map(|n| CString::new(n.as_str()).ok()).collect();
        let claimed_ptrs: Vec<*const c_char> = claimed_c.iter().map(|c| c.as_ptr()).collect();

        let mut result: Box<ffi::sigil_result> = Box::new(unsafe { std::mem::zeroed() });
        result.struct_version = ffi::SIGIL_RESULT_V7;
        put(&mut result.title_id, &id.title_id);
        put(&mut result.raw_serial, &id.raw_serial);
        put(&mut result.save_id, &id.save_id);
        result.platform = platform_enum(&route.platform);
        result.features = id.features;
        put(&mut result.n64_header, &id.n64_header);
        put(&mut result.n64_md5, &id.n64_md5);
        put(&mut result.n64_md5_n64, &id.n64_md5_n64);

        let profile = implied_profile.or_else(|| route.profile.clone()).and_then(|p| CString::new(p).ok());
        Some(Call {
            layout_ptr: layout.as_ptr(),
            platform_ptr: platform.as_ptr(),
            content_ptr: content.as_ptr(),
            root_ptr: root_c.as_ptr(),
            profile_ptr: profile.as_ref().map_or(ptr::null(), |p| p.as_ptr()),
            _layout: layout,
            _platform: platform,
            _content: content,
            _root: root_c,
            _profile: profile,
            _opt_strings: opt_strings,
            _claimed: claimed_c,
            claimed_ptrs,
            opts,
            listing,
            listing_ptrs,
            result,
            fs,
            state: state.map(<[u8]>::to_vec).unwrap_or_default(),
        })
    }

    fn request(&self) -> ffi::sigil_sync_request {
        let mut r: ffi::sigil_sync_request = unsafe { std::mem::zeroed() };
        r.struct_version = ffi::SIGIL_SYNC_REQUEST_V5;
        r.save.struct_version = ffi::SIGIL_SAVE_REQUEST_V1;
        r.save.layout = self.layout_ptr;
        r.save.platform = self.platform_ptr;
        r.save.content_path = self.content_ptr;
        r.save.result = &*self.result;
        r.save.features = self.result.features;
        r.save.options = if self.opts.is_empty() { ptr::null() } else { self.opts.as_ptr() };
        r.save.option_count = self.opts.len();
        r.save.listing = self.listing_ptrs.as_ptr();
        r.save.listing_count = self.listing_ptrs.len() - 1;
        r.save.open = Some(open_cb);
        r.save.open_ctx = &*self.fs as *const FsCtx as *mut c_void;
        r.save.root_path = self.root_ptr;
        r.save.profile = self.profile_ptr;
        r.state = if self.state.is_empty() { ptr::null() } else { self.state.as_ptr() };
        r.state_len = self.state.len();
        r.claimed = if self.claimed_ptrs.is_empty() { ptr::null() } else { self.claimed_ptrs.as_ptr() };
        r.claimed_count = self.claimed_ptrs.len();
        r.write = Some(write_cb);
        r.write_ctx = &*self.fs as *const FsCtx as *mut c_void;
        r.remove = Some(remove_cb);
        r.make_dir = Some(make_dir_cb);
        r
    }
}

struct Out(*mut ffi::sigil_sync_result);
impl Out {
    fn result(&self) -> Option<&ffi::sigil_sync_result> {
        unsafe { self.0.as_ref() }
    }
}
impl Drop for Out {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ffi::sigil_sync_result_free(self.0) };
        }
    }
}

fn no_result() -> UnitError {
    UnitError::from_code(ffi::SIGIL_ERR_INVALID_ARG, "sigil reported success but returned no result".into(), 0)
}

fn bytes(p: *const u8, len: usize) -> Vec<u8> {
    if p.is_null() || len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(p, len) }.to_vec()
    }
}

fn error_from(rc: c_int, out: &Out) -> UnitError {
    let (problem, blocks) = out.result().map_or((String::new(), 0), |r| (get(&r.problem), r.blocks_short));
    UnitError::from_code(rc, problem, blocks)
}

/// The game ids carried by the saves on a memory card; none for a file Sigil can't read as one.
pub(crate) fn card_owners(card: &Path) -> Vec<String> {
    let Some(path) = path_cstring(card) else { return Vec::new() };
    let io = unsafe { ffi::sigil_io_open_file(path.as_ptr()) };
    if io.is_null() {
        return Vec::new();
    }
    let mut listing: *mut ffi::sigil_card_listing = ptr::null_mut();
    let rc = unsafe { ffi::sigil_card_list(io, &mut listing) };
    let owners = match unsafe { listing.as_ref() } {
        Some(l) if rc == ffi::SIGIL_OK && !l.entries.is_null() => {
            unsafe { std::slice::from_raw_parts(l.entries, l.entry_count) }.iter().map(|e| get(&e.owner_id)).collect()
        }
        _ => Vec::new(),
    };
    unsafe {
        ffi::sigil_card_listing_free(listing);
        ffi::sigil_io_close(io);
    }
    owners
}

pub fn has_unowned_saves(sigil_platform: &str) -> bool {
    matches!(sigil_platform, "segacd" | "dreamcast" | "saturn")
}

#[derive(Debug, Clone, Default)]
pub struct Collected {
    pub unit: Option<Unit>,
    pub unowned: Vec<String>,
}

pub fn collect(route: &Route, id: &Identity, content_name: &str, state: Option<&[u8]>) -> Result<Option<Unit>, UnitError> {
    Ok(collect_claiming(route, id, content_name, state, &[])?.unit)
}

pub fn collect_claiming(route: &Route, id: &Identity, content_name: &str, state: Option<&[u8]>, claimed: &[String]) -> Result<Collected, UnitError> {
    if !is_dir(&route.root) {
        return Ok(Collected::default());
    }
    let Some(call) = Call::new(route, id, content_name, state, claimed) else { return Ok(Collected::default()) };
    let req = call.request();
    let mut out = Out(ptr::null_mut());
    let rc = unsafe { ffi::sigil_collect(&req, &mut out.0) };
    if rc != ffi::SIGIL_OK {
        let e = error_from(rc, &out);
        return if e.is_not_found() { Ok(Collected::default()) } else { Err(e) };
    }
    let Some(r) = out.result() else { return Err(no_result()) };
    let unowned: Vec<String> = if r.unowned.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(r.unowned, r.unowned_count) }.iter().map(|n| get(n)).collect()
    };
    if r.restore_again != 0 {
        tracing::warn!("{}: the emulator overwrote what was just restored", route.layout);
    }
    let data = bytes(r.data, r.len);
    if data.is_empty() {
        return Ok(Collected { unit: None, unowned });
    }
    let shape = match r.shape {
        ffi::SIGIL_SAVE_SHAPE_MULTI => Shape::Multi,
        ffi::SIGIL_SAVE_SHAPE_FOLDER => Shape::Folder,
        _ => Shape::Single,
    };
    let unit = Unit {
        artifact: get(&r.artifact),
        shape,
        content_hash: get(&r.content_hash),
        identity_hash: get(&r.identity_hash),
        changed: r.changed != 0,
        state: bytes(r.state, r.state_len),
        restore_again: r.restore_again != 0,
        data,
    };
    Ok(Collected { unit: Some(unit), unowned })
}

// =====================================================================================================
// REMOVE-WITH-SIGIL-bce368c: TEMPORARY PSP INSTALL GUARD
//
// DELETE THIS, AND ITS TESTS, WHEN `crates/sigil-sys` VENDORS SIGIL `bce368c` OR LATER.
// That Sigil protects these installs itself. `crates/sigil-sys/vendor/PINNED` says which one is vendored.
//
// Remove all of it, in the same change as the bump:
//   1. this block;
//   2. the `if` in `restore` that calls `hide_psp_installs`, and the `mut` on `call` there;
//   3. the whole file `crates/romm-core/tests/psp_install_guard_tests.rs`;
//   4. the notes in `DESIGN.md` and `crates/sigil-sys/VENDOR.md`.
// `git grep -n REMOVE-WITH-SIGIL-bce368c` finds each place.
//
// Why it exists: Monster Hunter Freedom Unite and Peace Walker write installed game data the way they
// write saves. Sigil `d65cddd` counts it as part of the save, so restoring a save that lacks it deletes
// it. This hides those folders from restore ONLY. Collect must keep uploading them: a save without them
// makes another device on `d65cddd` delete its own.
// =====================================================================================================
impl Call {
    fn hide_psp_installs(&mut self) {
        let is_install = |rel: &str| {
            rel.split('/').any(|part| ["ULES01213DAT", "ULUS10509DAT"].iter().any(|name| part.eq_ignore_ascii_case(name)))
        };
        self.listing.retain(|p| !p.to_str().is_ok_and(is_install));
        self.listing_ptrs = self.listing.iter().map(|c| c.as_ptr()).chain([ptr::null()]).collect();
    }
}
// ============================== END REMOVE-WITH-SIGIL-bce368c ========================================

/// `unit_name` is the file name the server stored the unit under. A one-file unit's bytes say what kind of save it
/// is but not always where it goes (which N64 controller pak, say), so Sigil reads that from the name.
pub fn restore(route: &Route, id: &Identity, content_name: &str, unit: &[u8], unit_name: Option<&str>, state: Option<&[u8]>) -> Result<Restored, UnitError> {
    let Some(mut call) = Call::new(route, id, content_name, state, &[]) else {
        return Err(UnitError::from_code(ffi::SIGIL_ERR_INVALID_ARG, "unusable path or name".into(), 0));
    };
    // REMOVE-WITH-SIGIL-bce368c: delete this `if`, and the `mut` on `call` above.
    if route.platform == "psp" {
        call.hide_psp_installs();
    }
    let unit_name = unit_name.and_then(|n| CString::new(n).ok());
    let mut req = call.request();
    req.overwrite_local = 1;
    req.unit_name = unit_name.as_ref().map_or(ptr::null(), |n| n.as_ptr());
    let mut out = Out(ptr::null_mut());
    let rc = unsafe { ffi::sigil_restore(&req, unit.as_ptr(), unit.len(), &mut out.0) };
    if rc != ffi::SIGIL_OK {
        return Err(error_from(rc, &out));
    }
    let Some(r) = out.result() else { return Err(no_result()) };
    Ok(Restored { state: bytes(r.state, r.state_len), hardcore_marker: r.hardcore_marker != 0 })
}

pub fn newest_mtime(route: &Route, id: &Identity, content_name: &str) -> Option<std::time::SystemTime> {
    if !is_dir(&route.root) {
        return None;
    }
    let call = Call::new(route, id, content_name, None, &[])?;
    let req = call.request();
    let mut unit: *mut ffi::sigil_save_unit = ptr::null_mut();
    let rc = unsafe { ffi::sigil_save_resolve(&req.save, &mut unit) };
    if rc != ffi::SIGIL_OK {
        return None;
    }
    let u = unsafe { unit.as_ref() }?;
    let members: &[ffi::sigil_save_member] = if u.members.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(u.members, u.member_count) } };
    let unkeyed: &[[c_char; ffi::SIGIL_SAVE_PATH_MAX]] = if u.unkeyed.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(u.unkeyed, u.unkeyed_count) } };

    let fs = &call.fs;
    let own = members.iter().filter(|m| m.present != 0).map(|m| get(&m.path));
    let newest = newest_of(fs, own)
        .or_else(|| newest_of(fs, unkeyed.iter().map(|p| get(p))))
        .or_else(|| newest_of(fs, call.listing.iter().filter_map(|p| p.to_str().ok().map(str::to_string))));
    unsafe { ffi::sigil_save_unit_free(unit) };
    newest
}

fn newest_of(fs: &FsCtx, paths: impl IntoIterator<Item = String>) -> Option<std::time::SystemTime> {
    paths.into_iter().filter(|p| !p.ends_with('/')).filter_map(|p| std::fs::metadata(fs.path(&p)).ok()?.modified().ok()).max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        for (n, d) in entries {
            if n.ends_with('/') {
                w.add_directory(*n, o).unwrap();
            } else {
                w.start_file(*n, o).unwrap();
                w.write_all(d).unwrap();
            }
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn plain_files_hash_as_md5() {
        assert_eq!(content_hash(b"hello"), "5d41402abc4b2a76b9719d911017c592");
    }

    #[test]
    fn zips_hash_by_entry_names_and_contents_not_bytes() {
        let a = zip_of(&[("G/DATA.BIN", b"aaa"), ("G/PARAM.SFO", b"bbb")]);
        let b = zip_of(&[("G/", b""), ("G/PARAM.SFO", b"bbb"), ("G/DATA.BIN", b"aaa")]);
        assert_ne!(a, b);
        assert_eq!(content_hash(&a), content_hash(&b));
        let prefixed = zip_of(&[("SAVEDATA/G/DATA.BIN", b"aaa"), ("SAVEDATA/G/PARAM.SFO", b"bbb")]);
        assert_ne!(content_hash(&a), content_hash(&prefixed));
        assert_ne!(content_hash(&a), saves::md5_bytes(&a));
    }

    #[test]
    fn hash_matches_romms_algorithm_for_a_known_zip() {
        let z = zip_of(&[("PARAM.SFO", b"bbb"), ("DATA.BIN", b"aaa")]);
        let lines = format!("DATA.BIN:{}\nPARAM.SFO:{}", saves::md5_bytes(b"aaa"), saves::md5_bytes(b"bbb"));
        assert_eq!(content_hash(&z), saves::md5_bytes(lines.as_bytes()));
    }

    #[test]
    fn only_systems_that_find_saves_by_game_id_need_one() {
        for p in ["psp", "psx", "ps2", "gamecube", "wii", "3ds", "xbox360"] {
            assert!(needs_game_id(p), "{p}");
        }
        for p in ["gb", "gbc", "n64", "dreamcast", "segacd", "snes"] {
            assert!(!needs_game_id(p), "{p}");
        }
        assert!(!Identity::default().has_id());
        assert!(Identity { save_id: "X".into(), ..Default::default() }.has_id());
    }

    #[test]
    fn romm_platform_slugs_are_normalised() {
        assert_eq!(platform_slug("new-nintendo-3ds"), "3ds");
        assert_eq!(platform_slug("ngc"), "gamecube");
        assert_eq!(platform_slug("dc"), "dreamcast");
        assert_eq!(platform_slug("psp"), "psp");
    }

    #[test]
    fn identity_survives_the_state_file() {
        let id = Identity { source: "/r/a.iso".into(), platform: "psp".into(), title_id: "ULUS10064".into(), save_id: "ULUS10064".into(), ..Default::default() };
        let back: Identity = serde_json::from_str(&serde_json::to_string(&id).unwrap()).unwrap();
        assert_eq!(id, back);
        assert_eq!(serde_json::from_str::<Identity>("{}").unwrap(), Identity::default());
    }

    #[test]
    fn m3u_identifies_from_its_first_disc() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("disc1.chd"), "x").unwrap();
        std::fs::write(t.path().join("game.m3u"), "# comment\n\ndisc1.chd\ndisc2.chd\n").unwrap();
        assert_eq!(resolve_playlist(&t.path().join("game.m3u")), t.path().join("disc1.chd"));
        std::fs::write(t.path().join("bad.m3u"), "gone.chd\n").unwrap();
        assert_eq!(resolve_playlist(&t.path().join("bad.m3u")), t.path().join("bad.m3u"));
    }

    fn disc_dir(files: &[&str]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for f in files {
            let p = t.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        t
    }

    #[test]
    fn the_playlists_order_decides_the_first_disc() {
        let t = disc_dir(&["MyGame (Disk 1).iso", "MyGame (Disk 2).iso"]);
        std::fs::write(t.path().join("a.m3u"), "MyGame (Disk 2).iso\nMyGame (Disk 1).iso\n").unwrap();
        assert_eq!(resolve_playlist(&t.path().join("a.m3u")), t.path().join("MyGame (Disk 2).iso"));
    }

    #[test]
    fn untidy_playlists_still_resolve() {
        let t = disc_dir(&["Disk 1.iso", "Sub/Disk 1.iso"]);
        let m3u = t.path().join("g.m3u");
        std::fs::write(&m3u, "\u{feff}#EXTM3U\r\n\r\n# the first disc\r\nDisk 1.iso\r\nDisk 2.iso\r\n").unwrap();
        assert_eq!(resolve_playlist(&m3u), t.path().join("Disk 1.iso"));
        std::fs::write(&m3u, "Sub\\Disk 1.iso\r\n").unwrap();
        assert_eq!(resolve_playlist(&m3u), t.path().join("Sub/Disk 1.iso"));
        std::fs::write(&m3u, b"# made by \xff\xfe\nDisk 1.iso\n").unwrap();
        assert_eq!(resolve_playlist(&m3u), t.path().join("Disk 1.iso"));
        std::fs::write(&m3u, "Disk 1.iso").unwrap();
        assert_eq!(resolve_playlist(&m3u), t.path().join("Disk 1.iso"));
    }

    #[test]
    fn a_playlist_that_names_nothing_usable_comes_back_unchanged() {
        let t = disc_dir(&["Disk 1.iso"]);
        let m3u = t.path().join("g.m3u");
        for body in ["", "# only a comment\n", "gone.iso\n"] {
            std::fs::write(&m3u, body).unwrap();
            assert_eq!(resolve_playlist(&m3u), m3u, "{body:?}");
        }
        assert_eq!(resolve_playlist(&t.path().join("Disk 1.iso")), t.path().join("Disk 1.iso"));
        assert_eq!(resolve_playlist(&t.path().join("missing.m3u")), t.path().join("missing.m3u"));
        assert!(is_playlist(Path::new("A.M3U")) && !is_playlist(Path::new("a.iso")));
    }

    fn cue(files: &[&str], body: &str) -> (tempfile::TempDir, PathBuf) {
        let t = disc_dir(files);
        let sheet = t.path().join("g.cue");
        std::fs::write(&sheet, body).unwrap();
        (t, sheet)
    }

    #[test]
    fn a_cue_sheet_resolves_to_its_data_track_file() {
        let (t, sheet) = cue(&["My Game.bin"], "FILE \"My Game.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n");
        assert_eq!(resolve_cue_sheet(&sheet), t.path().join("My Game.bin"), "a quoted name may hold spaces");
        std::fs::write(&sheet, "\u{feff}REM GENRE x\r\n\tfile My.bin binary\r\n  track 01 mode2/2352\r\n").unwrap();
        std::fs::write(t.path().join("My.bin"), "x").unwrap();
        assert_eq!(resolve_cue_sheet(&sheet), t.path().join("My.bin"));
    }

    #[test]
    fn a_cue_sheet_skips_audio_and_takes_the_first_data_file() {
        let (t, sheet) = cue(
            &["Track 01.bin", "Track 02.bin", "Track 03.bin"],
            "FILE \"Track 01.bin\" BINARY\n TRACK 01 AUDIO\n FILE \"Track 02.bin\" BINARY\n TRACK 02 MODE2/2352\n FILE \"Track 03.bin\" BINARY\n TRACK 03 MODE2/2352\n",
        );
        assert_eq!(resolve_cue_sheet(&sheet), t.path().join("Track 02.bin"));
        std::fs::write(&sheet, "FILE \"Track 01.bin\" BINARY\n TRACK 01 MODE2/2352\n FILE \"Track 02.bin\" BINARY\n TRACK 02 AUDIO\n").unwrap();
        assert_eq!(resolve_cue_sheet(&sheet), t.path().join("Track 01.bin"));
    }

    #[test]
    fn a_cue_sheet_made_on_windows_resolves() {
        let (t, sheet) = cue(&["Sub/Game.bin"], "FILE \"Sub\\Game.bin\" BINARY\r\nTRACK 01 MODE2/2352\r\n");
        assert_eq!(resolve_cue_sheet(&sheet), t.path().join("Sub/Game.bin"));
    }

    #[test]
    fn a_cue_sheet_that_names_no_usable_data_file_comes_back_unchanged() {
        let (t, sheet) = cue(&["Game.bin", "Game.wav"], "");
        for (what, body) in [
            ("empty", ""),
            ("the file is not there", "FILE \"gone.bin\" BINARY\n TRACK 01 MODE2/2352\n"),
            ("audio only", "FILE \"Game.wav\" WAVE\n TRACK 01 AUDIO\n"),
            ("no TRACK line", "FILE \"Game.bin\" BINARY\n"),
            ("TRACK before any FILE", "TRACK 01 MODE2/2352\nFILE \"Game.bin\" BINARY\n"),
            ("a FILE with no name", "FILE\n TRACK 01 MODE2/2352\n"),
        ] {
            std::fs::write(&sheet, body).unwrap();
            assert_eq!(resolve_cue_sheet(&sheet), sheet, "{what}");
        }
        assert_eq!(resolve_cue_sheet(&t.path().join("Game.bin")), t.path().join("Game.bin"), "not a sheet");
        assert_eq!(resolve_cue_sheet(&t.path().join("missing.cue")), t.path().join("missing.cue"));
        assert!(is_cue_sheet(Path::new("A.CUE")) && !is_cue_sheet(Path::new("a.bin")));
    }

    #[test]
    fn a_hostile_cue_sheet_cannot_panic_the_parser() {
        let (_t, sheet) = cue(&["Game.bin"], "");
        for body in [
            "FILE \"Game.bin\" BINARY\n TRACK 01 A\u{d6}\u{d6}\n",          // byte 4 inside a 2-byte char
            "FILE \"Game.bin\" BINARY\n TRACK 01 \u{1f4bf}\u{1f4bf}\n",      // 4-byte chars
            "FILE \"Game.bin\n TRACK 01 MODE1\n",                           // unterminated quote
            "FILE \"\" BINARY\n TRACK\n TRACK 01\n",                        // empty and truncated tokens
            "\"\"\"\"\"\"\n\n   \n\t\n",
        ] {
            std::fs::write(&sheet, body).unwrap();
            let _ = resolve_cue_sheet(&sheet); // must return, whatever it returns
        }
        std::fs::write(&sheet, b"\xff\xfe FILE \"Game.bin\" BINARY\n\xff TRACK 01 MODE2/2352\n").unwrap();
        let _ = resolve_cue_sheet(&sheet);
        std::fs::write(&sheet, "REM x\n".repeat(200_000)).unwrap();
        assert_eq!(resolve_cue_sheet(&sheet), sheet);
    }

    /// A PARAM.SFO with the given TITLE_ID, in Sony's format (header, one index entry, key table, data table).
    fn sfo(title_id: &str) -> Vec<u8> {
        let key = b"TITLE_ID\0";
        let mut data = title_id.as_bytes().to_vec();
        data.push(0);
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let (key_off, data_off) = (20u32 + 16, 20u32 + 16 + key.len() as u32);
        let mut v = vec![0, b'P', b'S', b'F'];
        v.extend_from_slice(&0x101u32.to_le_bytes());
        v.extend_from_slice(&key_off.to_le_bytes());
        v.extend_from_slice(&data_off.to_le_bytes());
        v.extend_from_slice(&1u32.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes()); // key offset
        v.extend_from_slice(&0x0204u16.to_le_bytes()); // a UTF-8 string
        v.extend_from_slice(&(title_id.len() as u32 + 1).to_le_bytes());
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes()); // data offset
        v.extend_from_slice(key);
        v.extend_from_slice(&data);
        v
    }

    #[test]
    fn a_ps3_folder_game_is_identified_from_the_param_sfo_beside_its_eboot() {
        let t = tempfile::tempdir().unwrap();
        let usrdir = t.path().join("Game/PS3_GAME/USRDIR");
        std::fs::create_dir_all(&usrdir).unwrap();
        std::fs::write(usrdir.join("EBOOT.BIN"), b"SCE\0not an id").unwrap();
        std::fs::write(t.path().join("Game/PS3_GAME/PARAM.SFO"), sfo("BLUS30443")).unwrap();
        let id = identify(&usrdir.join("EBOOT.BIN"), "ps3");
        assert_eq!((id.title_id.as_str(), id.platform.as_str()), ("BLUS30443", "ps3"), "{id:?}");
        assert_eq!(id.source, usrdir.join("EBOOT.BIN").to_string_lossy());
        // an installed package keeps the SFO next to USRDIR, and the name may be in any case
        let p = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(p.path().join("NPUB30024/USRDIR")).unwrap();
        std::fs::write(p.path().join("NPUB30024/USRDIR/eboot.bin"), b"SCE\0").unwrap();
        std::fs::write(p.path().join("NPUB30024/param.sfo"), sfo("NPUB30024")).unwrap();
        assert_eq!(identify(&p.path().join("NPUB30024/USRDIR/eboot.bin"), "ps3").title_id, "NPUB30024");
    }

    #[test]
    fn an_eboot_with_no_param_sfo_near_it_is_left_alone() {
        let t = tempfile::tempdir().unwrap();
        let eboot = t.path().join("G/PS3_GAME/USRDIR/EBOOT.BIN");
        std::fs::create_dir_all(eboot.parent().unwrap()).unwrap();
        std::fs::write(&eboot, b"SCE\0").unwrap();
        assert_eq!(identity_source(eboot.clone(), "ps3"), eboot);
        assert!(!identify(&eboot, "ps3").has_id());
        // other platforms, and other files, are never redirected
        std::fs::write(t.path().join("G/PS3_GAME/PARAM.SFO"), sfo("BLUS30443")).unwrap();
        assert_eq!(identity_source(eboot.clone(), "psp"), eboot);
        let iso = t.path().join("G/Game.iso");
        assert_eq!(identity_source(iso.clone(), "ps3"), iso);
    }
}
