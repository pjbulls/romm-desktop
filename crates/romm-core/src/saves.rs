//! Local file helpers: hashing, safe paths, atomic writes, state-file snapshots, and the reader
//! for the zip "bundle" older romm-desktop versions uploaded.
//!
//! What a game's save *is*, and the format it travels in, is decided by `unit` (Sigil, as in
//! Argosy). The bundle format here (a zip with a `romm-bundle.json` manifest and data-root-relative
//! paths) is no longer written; it is only read, so saves uploaded before the switch still restore.
//!
//! Safety rules enforced here:
//!   * restoring a bundle never writes outside the emulator's data root;
//!   * any local file about to be overwritten is first copied to the backup dir;
//!   * writes go through a temp file + rename, so a crash can't leave a torn memory card.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;
use zip::ZipArchive;

use crate::error::{Error, Result};

/// The slot romm-desktop keeps its "current" save in. RomM pairs saves on
/// (rom_id, slot), and we additionally scope negotiation to our emulator id.
pub const SLOT: &str = "autosave";
pub const MANIFEST: &str = "romm-bundle.json";

pub fn md5_bytes(b: &[u8]) -> String {
    hex::encode(Md5::digest(b))
}

/// A zip entry's name for an error message. `ZipFile::name` can fail (a name that is not UTF-8 is
/// decoded as CP437, and the decode is fallible), so this falls back to a lossy reading of the raw
/// bytes: a message can always be written. It is for people to read; never decide anything from it
/// (use `entry_path`, or `name` and handle the error, for that).
pub(crate) fn entry_label<R: Read + ?Sized>(entry: &zip::read::ZipFile<'_, R>) -> String {
    entry.name().map_or_else(|_| String::from_utf8_lossy(entry.name_raw()).into_owned(), |n| n.into_owned())
}

/// Where a zip entry would land, relative to the folder being unpacked into, or `None` if it must
/// be refused: `enclosed_name` (no `..` out of the folder, no NUL, no root or drive *after* a first
/// component), plus a refusal of a name that *starts* with a root or a drive.
///
/// The second part is deliberate. zip 2 refused an absolute entry name (`/etc/x`, `C:\x`); zip 9's
/// `enclosed_name` instead drops a leading root or drive and keeps the rest, so `/a/b` comes back as
/// `a/b`. That cannot leave the folder, but it is not the name the archive holds, and this code
/// refuses archives like that (see `safe_rel`) rather than rewrite them.
pub(crate) fn entry_path<R: Read + ?Sized>(entry: &zip::read::ZipFile<'_, R>) -> Option<PathBuf> {
    let raw = entry.name_raw();
    let rooted = matches!(raw.first(), Some(b'/' | b'\\'));
    let drive = matches!(raw, [d, b':', ..] if d.is_ascii_alphabetic());
    if rooted || drive {
        return None;
    }
    entry.enclosed_name()
}

/// MD5 of everything `r` yields, read in blocks so a large save is never held in memory twice.
pub fn md5_reader<R: Read>(r: &mut R) -> std::io::Result<String> {
    let mut h = Md5::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

pub fn md5_file(path: &Path) -> std::io::Result<String> {
    md5_reader(&mut fs::File::open(path)?)
}

/// Most entries an archive from the server may have before it is refused outright. A save is a
/// handful of files; this is for what is not a save, or is meant to do harm.
pub const MAX_ARCHIVE_ENTRIES: usize = 20_000;

/// Reads one archive entry in full, out of what is left of `budget` (which it reduces). `None` is
/// "too much": the entry says it is over budget, or turns out to be. What counts is what the entry
/// actually yields, not the size its header claims, so an archive can't understate itself.
pub fn read_within_budget<R: Read>(entry: &mut R, declared_size: u64, budget: &mut u64) -> std::io::Result<Option<Vec<u8>>> {
    if declared_size > *budget {
        return Ok(None);
    }
    let mut data = Vec::with_capacity(declared_size.min(1 << 24) as usize);
    entry.take(*budget + 1).read_to_end(&mut data)?;
    if data.len() as u64 > *budget {
        return Ok(None);
    }
    *budget -= data.len() as u64;
    Ok(Some(data))
}

/// Exactly `len` hex digits.
pub fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// An Xbox title id (original Xbox and Xbox 360 alike): 8 hex digits. It names a game's save
/// folder in xemu's disk image and in Xenia's content folder.
pub fn is_title_id(s: &str) -> bool {
    is_hex(s, 8)
}

pub fn iso(t: SystemTime) -> String {
    DateTime::<Utc>::from(t).format(ISO_FORMAT).to_string()
}

/// How RomM writes a timestamp.
pub const ISO_FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";

/// `20260109T143000`: what a backup folder or a conflict archive is named after, so each is told
/// apart from the others made on other occasions.
pub fn stamp() -> String {
    Utc::now().format("%Y%m%dT%H%M%S").to_string()
}

/// Archived copies kept during conflict resolution carry this marker in their name and are never
/// synced back.
pub const CONFLICT_MARK: &str = ".conflict-";

/// What a local copy that lost a conflict is called when it is kept on the server: `base`, the
/// marker, then a time stamp (`Zelda.state1.conflict-20260109T143000`). A save gives `base`
/// without its extension and puts the extension after the stamp.
pub fn conflict_name(base: &str) -> String {
    format!("{base}{CONFLICT_MARK}{}", stamp())
}

/// Where what a sync is about to overwrite is copied first: `<backups>/<stamp>/<emulator>`. Each
/// occasion gets a folder of its own, so a later backup can't overwrite an earlier one.
pub fn backup_dir_for(backups: &Path, emulator: &str) -> PathBuf {
    backups.join(stamp()).join(emulator)
}

fn rel_string(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// A relative path that stays inside its root, for a name that really has depth: a legacy bundle lists
/// `memcards/Mcd001.ps2`. A name that is one file or folder (a ROM's, a BIOS's, a platform's) is for
/// `safe_component`, which is what those are held to.
///
/// Every part of it must be a name `safe_component` accepts, so `..`, an empty part (which is what a
/// leading `/` or a `//` makes), `.` and a part that is a drive all fail, and so does what Windows
/// reads as something other than a file in that folder: a device (`NUL`, `con.txt`, `COM1`) and a
/// stream (`file:stream`, which writes into a file called `file`). `/` separates the parts, and so does
/// `\` on Windows. A path that `Path` would read as the same one with a part left out (`a//b`, `a/./b`,
/// `a/`) is refused too rather than tidied, as `entry_path` does for an archive.
pub fn safe_rel(s: &str) -> Option<PathBuf> {
    rel_is_safe(s, cfg!(windows)).then(|| PathBuf::from(s))
}

/// `safe_rel` for either kind of file system, so that what Windows refuses can be tested anywhere.
fn rel_is_safe(s: &str, windows: bool) -> bool {
    !s.is_empty() && s.split(|c| c == '/' || (windows && c == '\\')).all(|part| component_is_safe(part, windows))
}

/// One folder or file name taken from the server (a platform folder, a multi-file ROM's folder):
/// exactly one path component, so joining it onto a directory cannot leave that directory.
///
/// `safe_rel` is for a path with depth, and holds each part of one to these same rules. This is for
/// a name that is one step down and no more: never the directory itself (`""`, `.`) or its parent.
/// An absolute name is as bad as `..`, because `Path::join` with an absolute path *replaces* the base
/// rather than extending it.
/// Refused: empty, only dots (`.`, `..`, `...`), either kind of separator, control characters and,
/// on Windows, what the file system reads as a drive, a stream or a device (`C:`, `a:b`, `NUL`).
/// For a name that has to be what it is. A name that is only ours to choose is for `local_component`,
/// which makes a name Windows would refuse into one it takes.
pub fn safe_component(s: &str) -> Option<PathBuf> {
    component_is_safe(s, cfg!(windows)).then(|| PathBuf::from(s))
}

fn component_is_safe(s: &str, windows: bool) -> bool {
    if s.is_empty() || s.chars().all(|c| c == '.') {
        return false;
    }
    if s.chars().any(|c| c == '/' || c == '\\' || c.is_control()) {
        return false;
    }
    if windows {
        if s.chars().any(|c| matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
            return false;
        }
        if is_windows_device(s) {
            return false;
        }
    }
    true
}

/// Whether Windows reads `s` as a device and not as a file: `CON`, `con.txt` and `NUL .x` all name one,
/// whatever follows the first dot, and so do `COM1` to `COM9` and `LPT1` to `LPT9` (and the same with a
/// superscript digit), `CONIN$` and `CONOUT$`.
fn is_windows_device(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|p| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))))
}

/// A name the server gave for one file or folder of ours, as this machine's file system can have it: what
/// `safe_component` would refuse only because of what Windows does with it is changed to something it takes,
/// and everything else is as it was. Nowhere else is a name changed, so off Windows this is `safe_component`.
///
/// This is for a name that is only ever *ours*: the file a ROM is saved as, the folder a multi-file ROM is
/// unpacked into, a BIOS file. The server is still asked for the game by the name it has, and everything
/// after that (the launch path, the save names an emulator derives from it) goes by the name on disk. It is not
/// for a name that must stay what it is, such as an entry of an archive that a `.cue` sheet points at, or a
/// platform's folder.
///
/// On Windows:
/// - `: ` becomes ` - ` and any other `:` becomes `-` (`Zelda: Ocarina of Time.z64` is `Zelda - Ocarina of
///   Time.z64`; unchanged, it would be a stream called ` Ocarina of Time.z64` on a file called `Zelda`);
/// - `"` becomes `'`, `<` and `>` become `(` and `)`, `|` becomes `-`, and `?` and `*` are dropped;
/// - dots and spaces at the end go, which Windows would drop itself, so that `Game.` and `Game` are not
///   two names for one file;
/// - a device name gets an `_` after its stem (`NUL.iso` is `NUL_.iso`).
///
/// Two names the server has can end up as one here (`A: B` and `A - B`), and the second install would find
/// the first one's file. Refused as before, because no change makes them one file's name: an empty name, one
/// of only dots, a separator and a control character.
pub fn local_component(s: &str) -> Option<PathBuf> {
    local_name(s, cfg!(windows)).map(PathBuf::from)
}

/// `local_component` for either kind of file system, so that what is done for Windows can be tested anywhere.
fn local_name(s: &str, windows: bool) -> Option<String> {
    if s.chars().any(|c| c == '/' || c == '\\' || c.is_control()) {
        return None;
    }
    if !windows {
        return component_is_safe(s, false).then(|| s.to_string());
    }
    let mut out = String::with_capacity(s.len());
    let (mut prev, mut chars) = (None, s.chars().peekable());
    while let Some(c) = chars.next() {
        match c {
            // `Zelda: Ocarina` and `Zelda : Ocarina` are both `Zelda - Ocarina`.
            ':' => out.push_str(if prev != Some(' ') && chars.peek() == Some(&' ') { " -" } else { "-" }),
            '"' => out.push('\''),
            '<' => out.push('('),
            '>' => out.push(')'),
            '|' => out.push('-'),
            '?' | '*' => {}
            c => out.push(c),
        }
        prev = Some(c);
    }
    out.truncate(out.trim_end_matches(['.', ' ']).len());
    if is_windows_device(&out) {
        let at = out.find('.').unwrap_or(out.len());
        out.insert(at, '_');
    }
    component_is_safe(&out, true).then_some(out)
}

/// (size, mtime in ns) per file; much cheaper than hashing for large save states.
pub type StatSnapshot = BTreeMap<String, (u64, u128)>;

pub fn mtime_ns(t: SystemTime) -> u128 {
    t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

pub fn snapshot_stat(root: &Path, subdirs: &[String]) -> std::io::Result<StatSnapshot> {
    let mut snap = StatSnapshot::new();
    for sub in subdirs {
        let dir = root.join(sub);
        if !dir.is_dir() {
            continue;
        }
        for e in WalkDir::new(&dir).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
            let m = e.metadata().map_err(std::io::Error::other)?;
            snap.insert(rel_string(root, e.path()), (m.len(), mtime_ns(m.modified()?)));
        }
    }
    Ok(snap)
}

pub fn changed_stat(before: &StatSnapshot, after: &StatSnapshot) -> Vec<String> {
    after.iter().filter(|(k, v)| before.get(*k) != Some(*v)).map(|(k, _)| k.clone()).collect()
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Manifest {
    pub format: u32,
    pub emulator: String,
    pub files: Vec<String>,
}

pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// A zip an older romm-desktop uploaded: it carries the `romm-bundle.json` manifest and paths
/// relative to the emulator's data folder. Argosy's units never contain that file.
pub fn is_legacy_bundle(bytes: &[u8]) -> bool {
    is_zip(bytes) && ZipArchive::new(Cursor::new(bytes)).is_ok_and(|mut z| z.by_name(MANIFEST).is_ok())
}

/// Copy `path` (if it exists) to `backup_dir/<rel>`.
pub fn backup_file(path: &Path, backup_dir: &Path, rel: &str) -> std::io::Result<()> {
    if path.is_file() {
        let dest = backup_dir.join(rel);
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(path, dest)?;
    }
    Ok(())
}

/// Write via temp file + rename in the same directory.
///
/// The temp name is the writer's own (process and counter), not one fixed name per destination:
/// the desktop app and the CLI both rewrite `state.json` and `config.toml`, and with a shared temp
/// name the second writer truncated the very file the first one had just renamed into place.
pub fn write_atomic(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = unique_temp(dest);
    let written = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, dest));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn unique_temp(dest: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = dest.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(format!(".{}-{}.romm-tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    dest.with_file_name(name)
}

/// Restore an older romm-desktop bundle under `root`. Returns the relative paths written.
pub fn unpack_bundle(bytes: &[u8], root: &Path, backup_dir: &Path) -> Result<Vec<String>> {
    unpack_bundle_within(bytes, root, backup_dir, MAX_ARCHIVE_ENTRIES, MAX_BUNDLE_BYTES)
}

/// A legacy bundle holds a few save files and memory cards; nothing legitimate comes near this.
const MAX_BUNDLE_BYTES: u64 = 1 << 30;

fn unpack_bundle_within(bytes: &[u8], root: &Path, backup_dir: &Path, max_entries: usize, max_bytes: u64) -> Result<Vec<String>> {
    let mut ar = ZipArchive::new(Cursor::new(bytes))?;
    let manifest: Manifest = {
        let mut m = ar
            .by_name(MANIFEST)
            .map_err(|_| Error::msg("not a romm-desktop save bundle (no manifest)"))?;
        let mut s = String::new();
        m.read_to_string(&mut s)?;
        serde_json::from_str(&s)?
    };
    if manifest.format != 1 {
        return Err(Error::msg(format!("unsupported bundle format {}", manifest.format)));
    }
    if manifest.files.len() > max_entries {
        return Err(Error::msg(format!("the save bundle lists {} files; refusing to unpack it", manifest.files.len())));
    }
    // Validate every path, and read every file, up front so we never half-restore.
    for f in &manifest.files {
        safe_rel(f).ok_or_else(|| Error::msg(format!("refusing unsafe path in bundle: {f}")))?;
    }
    let mut budget = max_bytes;
    let mut contents = Vec::with_capacity(manifest.files.len());
    for f in &manifest.files {
        let mut entry = ar.by_name(f)?;
        let size = entry.size();
        let data = read_within_budget(&mut entry, size, &mut budget)?
            .ok_or_else(|| Error::msg(format!("the save bundle unpacks to more than {} MiB; refusing to unpack it", max_bytes >> 20)))?;
        contents.push(data);
    }
    let mut written = Vec::new();
    for (f, data) in manifest.files.iter().zip(contents) {
        let dest = root.join(safe_rel(f).expect("validated"));
        if dest.is_file() && fs::read(&dest)? != data {
            backup_file(&dest, backup_dir, f)?;
        }
        write_atomic(&dest, &data)?;
        written.push(f.clone());
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_md5_agrees_with_hashing_the_whole_buffer_at_every_block_boundary() {
        // The reader works in 64 KiB blocks: empty, one byte, either side of a block, several blocks.
        for len in [0usize, 1, 64 * 1024 - 1, 64 * 1024, 64 * 1024 + 1, 3 * 64 * 1024 + 17] {
            let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
            assert_eq!(md5_reader(&mut Cursor::new(&data)).unwrap(), md5_bytes(&data), "{len} bytes");
        }
    }

    #[test]
    fn md5_of_a_file_is_the_md5_of_its_contents() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.bin");
        let data = vec![7u8; 100_000];
        fs::write(&p, &data).unwrap();
        assert_eq!(md5_file(&p).unwrap(), md5_bytes(&data));
        assert!(md5_file(&t.path().join("missing")).is_err());
    }

    #[test]
    fn a_title_id_is_exactly_eight_hex_digits_in_either_case() {
        for ok in ["4D5307E6", "4d5307e6", "00000000"] {
            assert!(is_title_id(ok), "{ok}");
        }
        for bad in ["", "4D5307E", "4D5307E6A", "4D5307EG", " 4D5307E6", "4D53 7E6"] {
            assert!(!is_title_id(bad), "{bad:?}");
        }
        // Xenia's profile folders are named by a 16-digit XUID.
        assert!(is_hex("0123456789ABCDEF", 16) && !is_hex("0123456789ABCDE", 16));
    }

    #[test]
    fn a_stamp_is_a_sortable_second_resolution_timestamp() {
        let s = stamp();
        // 20260109T143000
        assert_eq!(s.len(), 15, "{s}");
        assert_eq!(s.as_bytes()[8], b'T', "{s}");
        assert!(s.bytes().enumerate().all(|(i, b)| i == 8 || b.is_ascii_digit()), "{s}");
    }

    #[test]
    fn a_conflict_name_is_the_base_then_the_marker_then_a_stamp() {
        let n = conflict_name("Zelda.state1");
        let stamp_part = n.strip_prefix("Zelda.state1.conflict-").unwrap_or_else(|| panic!("{n}"));
        assert_eq!(stamp_part.len(), 15, "{n}");
        assert!(n.contains(CONFLICT_MARK), "what the state sync filters out must be what is written: {n}");
    }

    #[test]
    fn a_backup_folder_is_the_stamp_then_the_emulator_under_the_backups() {
        let d = backup_dir_for(Path::new("/b"), "dolphin");
        assert_eq!(d.parent().and_then(Path::parent), Some(Path::new("/b")), "{d:?}");
        assert_eq!(d.file_name().and_then(|n| n.to_str()), Some("dolphin"));
        assert_eq!(d.parent().and_then(|p| p.file_name()).map(|n| n.len()), Some(15), "{d:?}");
    }

    fn write(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    /// A bundle exactly as older romm-desktop versions wrote it.
    fn legacy_bundle(emulator: &str, root: &Path, files: &[&str]) -> Vec<u8> {
        use std::io::Write;
        use zip::{write::SimpleFileOptions, ZipWriter};
        let opts = SimpleFileOptions::default();
        let mut names: Vec<String> = files.iter().map(|f| f.to_string()).collect();
        names.sort();
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        let manifest = Manifest { format: 1, emulator: emulator.to_string(), files: names.clone() };
        zw.start_file(MANIFEST, opts).unwrap();
        zw.write_all(&serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        for n in &names {
            zw.start_file(n, opts).unwrap();
            zw.write_all(&fs::read(root.join(n)).unwrap()).unwrap();
        }
        zw.finish().unwrap().into_inner()
    }

    #[test]
    fn legacy_bundles_are_recognised_and_unpacked_under_the_data_root() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        write(&src.join("SAVEDATA/ULUS10064DATA00/DATA.BIN"), "psp-save");
        write(&src.join("SAVEDATA/ULUS10064DATA00/PARAM.SFO"), "sfo");
        let bundle = legacy_bundle("ppsspp", &src, &["SAVEDATA/ULUS10064DATA00/DATA.BIN", "SAVEDATA/ULUS10064DATA00/PARAM.SFO"]);
        assert!(is_legacy_bundle(&bundle));

        let dst = t.path().join("dst");
        let written = unpack_bundle(&bundle, &dst, &t.path().join("bak")).unwrap();
        assert_eq!(written, ["SAVEDATA/ULUS10064DATA00/DATA.BIN", "SAVEDATA/ULUS10064DATA00/PARAM.SFO"]);
        assert_eq!(fs::read_to_string(dst.join("SAVEDATA/ULUS10064DATA00/DATA.BIN")).unwrap(), "psp-save");
    }

    struct MustNotBeRead;
    impl Read for MustNotBeRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("an entry that already says it is too big must not be read at all");
        }
    }

    #[test]
    fn an_entry_within_budget_is_read_and_charged_for() {
        let mut budget = 10;
        assert_eq!(read_within_budget(&mut Cursor::new(b"abcd"), 4, &mut budget).unwrap().as_deref(), Some(&b"abcd"[..]));
        assert_eq!(budget, 6);
        // The budget is shared by every entry of the archive, and may be used exactly.
        assert_eq!(read_within_budget(&mut Cursor::new(b"123456"), 6, &mut budget).unwrap().as_deref(), Some(&b"123456"[..]));
        assert_eq!(budget, 0);
        assert_eq!(read_within_budget(&mut Cursor::new(b""), 0, &mut budget).unwrap().as_deref(), Some(&b""[..]));
        assert_eq!(read_within_budget(&mut Cursor::new(b"x"), 1, &mut budget).unwrap(), None);
    }

    #[test]
    fn an_entry_that_admits_it_is_too_big_is_not_read() {
        let mut budget = 10;
        assert_eq!(read_within_budget(&mut MustNotBeRead, 11, &mut budget).unwrap(), None);
        assert_eq!(budget, 10);
    }

    #[test]
    fn an_entry_that_understates_its_size_is_still_caught_by_what_it_yields() {
        let mut budget = 50;
        // Its header says 10 bytes; it yields 100.
        assert_eq!(read_within_budget(&mut Cursor::new(vec![0u8; 100]), 10, &mut budget).unwrap(), None);
    }

    #[test]
    fn a_legacy_bundle_with_too_many_files_is_refused_and_nothing_is_written() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        for f in ["a.sav", "b.sav", "c.sav"] {
            write(&src.join(f), "x");
        }
        let bundle = legacy_bundle("dolphin", &src, &["a.sav", "b.sav", "c.sav"]);
        let dst = t.path().join("dst");

        let err = unpack_bundle_within(&bundle, &dst, &t.path().join("bak"), 2, 1 << 20).unwrap_err().to_string();

        assert!(err.contains("lists 3 files"), "{err}");
        assert!(!dst.exists());
        // At the limit is fine.
        assert_eq!(unpack_bundle_within(&bundle, &dst, &t.path().join("bak"), 3, 1 << 20).unwrap().len(), 3);
    }

    #[test]
    fn a_legacy_bundle_that_unpacks_to_too_much_is_refused_before_any_file_is_written() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        write(&src.join("a.sav"), &"a".repeat(600));
        write(&src.join("b.sav"), &"b".repeat(600));
        let bundle = legacy_bundle("dolphin", &src, &["a.sav", "b.sav"]);
        let dst = t.path().join("dst");

        // Each file is within the budget on its own; together they are not. The first must not be
        // left behind: a bundle is restored whole or not at all.
        let err = unpack_bundle_within(&bundle, &dst, &t.path().join("bak"), 10, 1000).unwrap_err().to_string();

        assert!(err.contains("unpacks to more than"), "{err}");
        assert!(!dst.join("a.sav").exists() && !dst.join("b.sav").exists(), "nothing may be half-restored");
    }

    #[test]
    fn an_argosy_unit_is_not_a_legacy_bundle() {
        use std::io::Write;
        use zip::{write::SimpleFileOptions, ZipWriter};
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        zw.start_file("ULUS10064DATA00/PARAM.SFO", SimpleFileOptions::default()).unwrap();
        zw.write_all(b"x").unwrap();
        let unit = zw.finish().unwrap().into_inner();
        assert!(is_zip(&unit));
        assert!(!is_legacy_bundle(&unit));
        assert!(!is_legacy_bundle(b"\x00\x01SRAM"));
    }

    #[test]
    fn unpack_backs_up_overwritten_files_only_when_different() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        write(&src.join("memcards/x.mcd"), "server");
        let bundle = legacy_bundle("duckstation", &src, &["memcards/x.mcd"]);

        let dst = t.path().join("dst");
        write(&dst.join("memcards/x.mcd"), "local-progress");
        let bak = t.path().join("bak");
        unpack_bundle(&bundle, &dst, &bak).unwrap();
        assert_eq!(fs::read_to_string(dst.join("memcards/x.mcd")).unwrap(), "server");
        assert_eq!(fs::read_to_string(bak.join("memcards/x.mcd")).unwrap(), "local-progress");

        // Same content again: nothing new to back up.
        fs::remove_dir_all(&bak).unwrap();
        unpack_bundle(&bundle, &dst, &bak).unwrap();
        assert!(!bak.exists());
    }

    #[test]
    fn rejects_path_traversal_in_manifest() {
        use std::io::Write;
        use zip::{write::SimpleFileOptions, ZipWriter};
        let t = tempfile::tempdir().unwrap();
        let opts = SimpleFileOptions::default();
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        zw.start_file(MANIFEST, opts).unwrap();
        zw.write_all(br#"{"format":1,"emulator":"x","files":["../evil.txt"]}"#).unwrap();
        zw.start_file("../evil.txt", opts).unwrap();
        zw.write_all(b"pwned").unwrap();
        let bytes = zw.finish().unwrap().into_inner();

        let root = t.path().join("root");
        let err = unpack_bundle(&bytes, &root, &t.path().join("bak")).unwrap_err();
        assert!(err.to_string().contains("unsafe path"), "{err}");
        assert!(!t.path().join("evil.txt").exists());
    }

    #[test]
    fn plain_files_are_not_bundles() {
        let t = tempfile::tempdir().unwrap();
        assert!(!is_zip(b"\x00\x01SRAM"));
        let err = unpack_bundle(b"nope", t.path(), t.path()).unwrap_err();
        assert!(matches!(err, Error::Zip(_)));
    }

    #[test]
    fn safe_rel_rules() {
        assert!(safe_rel("a/b.txt").is_some());
        assert!(safe_rel("../x").is_none());
        assert!(safe_rel("/etc/passwd").is_none());
        assert!(safe_rel("a/../../x").is_none());
        assert!(safe_rel("").is_none());
    }

    #[test]
    fn a_path_with_depth_is_checked_part_by_part_with_the_rules_for_one_name() {
        // The files a legacy bundle lists: the one place a path from the server has depth.
        for ok in ["Game.iso", "Game (USA) (Rev 1).iso", "memcards/Mcd001.ps2", "a/b/c.bin", "disc 1/Game.cue", "CONSOLE.bin", "a/COM10", ".hidden/x", "a..b/c"] {
            assert!(rel_is_safe(ok, false), "{ok:?}");
            assert!(rel_is_safe(ok, true), "{ok:?} on Windows");
        }
        // Where the path leaves its folder, or is not a file in it, on every system.
        for bad in ["", ".", "..", "../x", "a/../x", "a/..", "/etc/passwd", "/", "a//b", "a/./b", "./a", "a/", "a/b/", "a/b\0c", "a\nb"] {
            assert!(!rel_is_safe(bad, false), "{bad:?} must be refused everywhere");
            assert!(!rel_is_safe(bad, true), "{bad:?} must be refused on Windows too");
        }
        // A backslash separates parts on Windows, so `a\b` is a folder and a file there, and part of a name elsewhere.
        assert!(rel_is_safe("a\\b", true));
        assert!(!rel_is_safe("a\\b", false));
    }

    #[test]
    fn windows_devices_and_streams_are_refused_in_any_part_of_a_path() {
        // What let a file named by the server through to Windows as a device or a stream.
        for bad in [
            "NUL", "nul.bin", "CON", "dir/CON.txt", "dir/aux.iso", "a/b/PRN", "COM1", "a/lpt9.bin", "NUL /x",
            "file:stream", "Game.iso:Zone.Identifier", "a/b:c", "C:\\x", "C:x", "dir/C:", "what?.iso", "a/<b>", "a|b", "q\"q",
            "a\\..\\b", "..\\x", "dir\\NUL", "\\\\host\\share", "\\x",
        ] {
            assert!(!rel_is_safe(bad, true), "{bad:?} must be refused on Windows");
        }
        // Only there: on Linux a colon is a character in a name (and RomM libraries have them), and `NUL` is a file.
        for ok in ["NUL", "dir/CON.txt", "Zelda: Ocarina of Time.z64", "file:stream", "a/b:c", "what?.iso"] {
            assert!(rel_is_safe(ok, false), "{ok:?} is an ordinary name outside Windows");
        }
        // Names that only look like devices.
        for ok in ["COM10", "COM", "Nullsoft/x", "Auxiliary.bin", "console/log"] {
            assert!(rel_is_safe(ok, true), "{ok:?}");
        }
    }

    #[test]
    fn a_name_windows_would_mangle_is_made_into_one_it_takes() {
        for (given, want) in [
            ("Zelda: Ocarina of Time.z64", "Zelda - Ocarina of Time.z64"),
            ("Zelda : Link's Awakening.gb", "Zelda - Link's Awakening.gb"),
            ("Re:Zero.iso", "Re-Zero.iso"),
            ("Game.iso:Zone.Identifier", "Game.iso-Zone.Identifier"),
            ("C:x", "C-x"),
            ("Game \"Deluxe\" <USA> | Rev 1.iso", "Game 'Deluxe' (USA) - Rev 1.iso"),
            ("Who Framed Roger Rabbit?.nes", "Who Framed Roger Rabbit.nes"),
            ("A*B.bin", "AB.bin"),
            ("Game. ", "Game"),
            ("Game...", "Game"),
            ("Game.iso.", "Game.iso"),
            ("NUL.iso", "NUL_.iso"),
            ("con", "con_"),
            ("COM1.bin", "COM1_.bin"),
            ("lpt9", "lpt9_"),
            ("aux .x", "aux _.x"),
            ("COM\u{b9}.bin", "COM\u{b9}_.bin"),
            ("CONIN$", "CONIN$_"),
            ("Nul: The Game", "Nul - The Game"),
        ] {
            assert_eq!(local_name(given, true).as_deref(), Some(want), "{given:?}");
        }
    }

    #[test]
    fn a_name_that_windows_takes_as_it_is_is_left_as_it_is() {
        for same in ["Game (USA) (Rev 1).iso", "Super Mario Bros. 3.nes", "COM10", "COM", "Nullsoft.bin", "CONSOLE", "console.log", ".hidden", "a..b", "Zelda - Ocarina of Time.z64", "caf\u{e9}.iso", "\u{30b2}\u{30fc}\u{30e0}.iso"] {
            assert_eq!(local_name(same, true).as_deref(), Some(same), "{same:?}");
        }
    }

    #[test]
    fn what_a_change_cannot_make_into_one_files_name_is_still_refused() {
        // Not a name for one file, wherever.
        for bad in ["", ".", "..", "...", "a/b", "a\\b", "../x", "/etc/passwd", "C:\\x", "x\0y", "x\ny", "\t"] {
            assert_eq!(local_name(bad, true), None, "{bad:?} on Windows");
            assert_eq!(local_name(bad, false), None, "{bad:?} elsewhere");
        }
        // Names elsewhere, that nothing is left of once Windows' share of them is taken away.
        for empty in [" ", " . ", "???", "*", "?*?"] {
            assert_eq!(local_name(empty, true), None, "{empty:?} on Windows");
            assert_eq!(local_name(empty, false).as_deref(), Some(empty), "{empty:?} elsewhere");
        }
    }

    #[test]
    fn a_name_that_was_made_fit_is_fit_and_is_not_changed_again() {
        for given in ["Zelda: Ocarina of Time.z64", "NUL.iso", "Game. ", "a:b:c", "x | y", "<<>>", "\"\"", "COM1", "con.txt.", "Nul : The Game"] {
            let once = local_name(given, true).unwrap_or_else(|| panic!("{given:?} is a name"));
            assert!(component_is_safe(&once, true), "{given:?} -> {once:?}");
            assert_eq!(local_name(&once, true).as_deref(), Some(once.as_str()), "{given:?} -> {once:?} again");
        }
    }

    #[test]
    fn off_windows_a_name_is_taken_as_it_is_because_a_colon_or_a_device_name_is_an_ordinary_one_there() {
        for same in ["Zelda: Ocarina of Time.z64", "NUL.iso", "what?.iso", "Game. ", "a:b", "x | y"] {
            assert_eq!(local_name(same, false).as_deref(), Some(same), "{same:?}");
            assert_eq!(local_name(same, false).is_some(), component_is_safe(same, false));
        }
    }

    #[test]
    fn safe_rel_hands_back_the_name_it_was_given() {
        assert_eq!(safe_rel("a/b.txt"), Some(PathBuf::from("a/b.txt")));
        assert_eq!(safe_rel("Game.iso"), Some(PathBuf::from("Game.iso")));
        assert_eq!(safe_rel("a/b.txt").unwrap().components().count(), 2);
    }

    #[test]
    fn a_zip_entry_that_starts_at_a_root_or_a_drive_is_refused_not_rewritten() {
        use zip::{write::SimpleFileOptions, ZipWriter};
        let cases: [(&str, Option<&str>); 9] = [
            ("a/b.txt", Some("a/b.txt")),
            ("00000001/S/f", Some("00000001/S/f")),
            ("with space/c.txt", Some("with space/c.txt")),
            ("/etc/passwd", None),
            ("\\windows\\x", None),
            ("C:\\x", None),
            ("c:x", None),
            ("../x", None),
            ("a/../../x", None),
        ];
        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, _) in &cases {
            zw.start_file(*name, SimpleFileOptions::default()).unwrap();
        }
        let bytes = zw.finish().unwrap().into_inner();
        let mut ar = ZipArchive::new(Cursor::new(bytes)).unwrap();
        for (i, (name, want)) in cases.iter().enumerate() {
            let entry = ar.by_index(i).unwrap();
            assert_eq!(entry.name().unwrap(), *name, "the writer kept the name as given");
            assert_eq!(entry_path(&entry), want.map(PathBuf::from), "{name:?}");
        }
    }

    #[test]
    fn a_folder_name_from_the_server_is_one_step_down_and_nothing_else() {
        for ok in ["n64", "Halo 3 (USA) (Disc 1)", "Game: Subtitle", "v1.2", ".hidden", "a..b", "Mr. Driller."] {
            assert!(component_is_safe(ok, false), "{ok:?} is a plain name");
            assert!(safe_component(ok).is_some() == component_is_safe(ok, cfg!(windows)));
        }
        for bad in ["", ".", "..", "...", "../x", "x/..", "a/b", "/etc", "/home/u/.ssh", "\\\\host\\share", "a\\b", "..\\..\\x", "nul\0byte", "line\nbreak"] {
            assert!(!component_is_safe(bad, false), "{bad:?} must be refused everywhere");
            assert!(!component_is_safe(bad, true), "{bad:?} must be refused on Windows too");
            assert!(safe_component(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn windows_drives_streams_and_devices_are_refused_only_where_they_mean_something() {
        for bad in ["C:", "C:foo", "a:stream", "CON", "con", "Nul.txt", "COM1", "lpt9.iso", "AUX .x", "what?", "a|b", "<x>", "q\"q"] {
            assert!(!component_is_safe(bad, true), "{bad:?}");
        }
        // A colon is an ordinary character in a Linux file name, and RomM libraries have them.
        assert!(component_is_safe("Zelda: Ocarina of Time", false));
        assert!(!component_is_safe("Zelda: Ocarina of Time", true));
        // Only the exact device names: these are fine.
        for ok in ["CONSOLE", "COM10", "COM", "lpt", "Nullsoft", "Auxiliary"] {
            assert!(component_is_safe(ok, true), "{ok:?}");
        }
    }

    #[test]
    #[allow(clippy::join_absolute_paths)] // the absolute join below is the point: it is what the check guards against
    fn joining_an_accepted_name_cannot_leave_the_directory() {
        let root = Path::new("/roms/n64");
        for name in ["Game", "a..b", ".hidden"] {
            let joined = root.join(safe_component(name).unwrap());
            assert_eq!(joined.parent(), Some(root));
        }
        // What the check exists for: an absolute name replaces the base, `..` climbs out of it.
        assert_eq!(root.join("/home/u/.ssh"), Path::new("/home/u/.ssh"));
        assert!(safe_component("/home/u/.ssh").is_none());
        assert!(safe_component("..").is_none());
    }

    #[test]
    fn two_writers_of_one_file_never_share_a_temp_name() {
        let dest = Path::new("/x/state.json");
        let (a, b) = (unique_temp(dest), unique_temp(dest));
        assert_ne!(a, b);
        assert_eq!(a.parent(), dest.parent(), "the temp file sits beside the destination so the rename is atomic");
        assert!(a.to_string_lossy().ends_with(".romm-tmp"));
    }

    #[test]
    fn write_atomic_replaces_the_file_and_leaves_no_temp_behind() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("d/state.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(p.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("state.json")]);
    }

    #[test]
    fn a_failed_write_does_not_leave_its_temp_file_either() {
        let t = tempfile::tempdir().unwrap();
        // The destination is a directory, so the rename fails after the temp file was written.
        let dest = t.path().join("a_dir");
        fs::create_dir(&dest).unwrap();
        assert!(write_atomic(&dest, b"x").is_err());
        let names: Vec<_> = fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a_dir")]);
    }
}
