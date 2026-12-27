use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

use crate::api::types::{Platform, Rom};
use crate::api::RommClient;
use crate::error::{Error, Result};
use crate::resolve::Resolver;
use crate::saves::{local_component, md5_file, safe_component};
use crate::state::LocalRom;
use crate::sync::EmuEnv;

const LAUNCH_PRIORITY: &[&str] = &[
    "m3u", "cue", "gdi", "chd", "cso", "iso", "zar", "rvz", "gcz", "wia", "wbfs", "pbp", "img", "bin", "ccd", "mds",
    "xex", "xci", "xcz", "nsp", "nsz",
];

const SWITCH_PACKAGES: &[&str] = &["xci", "xcz", "nsp", "nsz"];

const BOOT_FILE: &str = "default.xex";

/// Track sheets. A dump in one of these is several files and one disc.
const SHEETS: &[&str] = &["cue", "gdi", "ccd", "mds"];

/// Single-file game formats that are never one disc of a set.
const CARTRIDGE: &[&str] = &[
    "nes", "unf", "unif", "sfc", "smc", "swc", "fig", "bs", "gb", "gbc", "sgb", "cgb", "gba", "n64", "z64", "v64", "ndd",
    "nds", "dsi", "srl", "3ds", "3dsx", "cci", "cxi", "cia", "app", "zcci", "zcia", "zcxi", "z3ds", "z3dsx", "md", "smd",
    "gen", "68k", "sms", "sg", "sc", "gg", "32x", "pce", "sgx", "ws", "wsc", "ngp", "ngc", "lnx", "lyx", "a26", "a52",
    "a78", "j64", "jag", "col", "int", "vec", "min", "sv", "vb", "vboy", "uze", "chf", "mx1", "mx2", "rom", "nsp", "xci",
    "nsz", "xcz", "wua", "wux", "wud", "rpx", "vpk", "pkg", "wad", "dol", "elf", "tic", "p8", "car",
];

/// Disk, tape and disc formats that `LAUNCH_PRIORITY` doesn't list. A playlist may swap between them.
const MEDIA: &[&str] = &[
    "fds", "adf", "adz", "dsk", "d64", "d71", "d80", "d81", "d82", "d88", "g64", "nib", "fdi", "fdd", "hdm", "hdf", "hdi",
    "hdv", "xdf", "dim", "ipf", "st", "stx", "atr", "woz", "po", "do", "2mg", "t64", "tap", "tzx", "cdt", "cas", "crt",
    "prg", "p00", "cdi", "gcm", "ciso", "zso", "nrg", "toc", "mdx", "xiso",
];

/// What a game folder carries that no emulator boots.
const DOCUMENTS: &[&str] = &[
    "pdf", "txt", "nfo", "diz", "htm", "html", "url", "rtf", "doc", "docx", "epub", "cbz", "cbr", "jpg", "jpeg", "png",
    "gif", "bmp", "webp", "tif", "tiff", "svg", "mp3", "flac", "ogg", "m4a", "wav", "mp4", "mkv", "avi", "webm", "sfv",
    "md5", "sha1", "crc", "json", "xml", "yml", "yaml", "ini", "cfg", "log", "dat", "sub", "sbi", "srm", "sav", "state",
    "ips", "bps", "ups", "xdelta", "ppf",
];

/// The subfolders RomM files as something other than the game itself, also as `…s` and `…es`.
const EXTRAS: &[&str] = &[
    "dlc", "hack", "manual", "walkthrough", "patch", "update", "mod", "demo", "translation", "prototype", "cheat",
    "soundtrack", "screenshot",
];

/// A PS3 game folder is booted through its `EBOOT.BIN`, which lives in a `USRDIR` (`PS3_GAME/USRDIR` on a disc
/// dump, `<title id>/USRDIR` on an installed package). Other `.bin` files in the folder are game data.
fn is_ps3_boot(path: &Path) -> bool {
    let name_is = |p: Option<&std::ffi::OsStr>, want: &str| p.and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(want));
    name_is(path.file_name(), "EBOOT.BIN") && name_is(path.parent().and_then(Path::file_name), "USRDIR")
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Whether `rel`, a path inside a game's folder, is under one of the `EXTRAS` folders. As on the
/// server, only the first folder counts.
fn is_extra(rel: &Path) -> bool {
    let mut parts = rel.components();
    let (Some(Component::Normal(top)), Some(_)) = (parts.next(), parts.next()) else { return false };
    let top = top.to_string_lossy().to_ascii_lowercase();
    EXTRAS.iter().any(|e| top.strip_prefix(e).is_some_and(|plural| matches!(plural, "" | "s" | "es")))
}

/// A Switch update or DLC that lies beside its game instead of in one of the `EXTRAS` folders, told apart by name.
fn is_switch_addon(path: &Path) -> bool {
    if !SWITCH_PACKAGES.contains(&extension(path).as_str()) {
        return false;
    }
    let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let tags: Vec<&str> = name.split('[').skip(1).filter_map(|t| t.split_once(']')).map(|(tag, _)| tag).collect();
    let title_id = tags.iter().filter(|t| t.len() == 16).find_map(|t| u64::from_str_radix(t, 16).ok());
    match title_id {
        // A game's own id is a multiple of 0x2000; its update is 0x800 above it and its DLC from 0x1001.
        Some(id) => id % 0x2000 != 0,
        None => tags.iter().any(|t| matches!(*t, "upd" | "update" | "dlc")),
    }
}

fn is_document(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if name.ends_with(".p8.png") {
        return false; // a PICO-8 cart
    }
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    // `.md` is a Mega Drive ROM as well as Markdown, so these go by name.
    matches!(stem, "readme" | "changelog" | "license") || DOCUMENTS.contains(&extension(path).as_str())
}

/// Whether a playlist is the thing to launch. RomM adds one to every zip that has none, naming every
/// file, so it may list a lone cartridge ROM, its hacks and its manual. It has to start on a disc, and
/// either name a second one or be for a cue or gdi dump: those have always launched through it, so
/// their saves are named after it. One that can't be read, or names nothing, is taken at its word.
fn is_launchable_playlist(playlist: &Path) -> bool {
    let Ok(text) = fs::read_to_string(playlist) else { return true };
    let mut entries = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| PathBuf::from(l.replace('\\', "/")));
    let is_disc = |e: &Path| !is_extra(e) && !is_document(e) && !CARTRIDGE.contains(&extension(e).as_str());
    let Some(first) = entries.next() else { return true };
    is_disc(&first) && (SHEETS.contains(&extension(&first).as_str()) || entries.any(|e| is_disc(&e)))
}

/// How `find_launch_file` ranks a file, lowest first.
type LaunchKey = (bool, bool, bool, usize, usize);

/// The file to hand the emulator. In order: not a document or a pointless playlist, not from an
/// extras folder, a boot file, the best kind of file, the one nearest the top, the first by name.
pub fn find_launch_file(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(LaunchKey, PathBuf)> = None;
    for e in WalkDir::new(dir).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
        let ext = extension(e.path());
        let ext = ext.as_str();
        let rank = LAUNCH_PRIORITY.iter().position(|x| *x == ext).unwrap_or_else(|| {
            let known = CARTRIDGE.contains(&ext) || MEDIA.contains(&ext) || e.path().to_string_lossy().to_ascii_lowercase().ends_with(".p8.png");
            LAUNCH_PRIORITY.len() + if known { 0 } else if matches!(ext, "zip" | "7z") { 1 } else { 2 }
        });
        let is_boot = e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(BOOT_FILE)) || is_ps3_boot(e.path());
        let unwanted = is_document(e.path()) || (ext == "m3u" && !is_launchable_playlist(e.path()));
        let extra = is_switch_addon(e.path()) || e.path().strip_prefix(dir).is_ok_and(is_extra);
        let key = (unwanted, extra, !is_boot, rank, e.depth());
        let better = match &best {
            None => true,
            Some((k, p)) => key < *k || (key == *k && e.path() < p.as_path()),
        };
        if better {
            best = Some((key, e.into_path()));
        }
    }
    best.map(|(_, p)| p)
}

pub fn extract_zip(zip_path: &Path, dest: &Path) -> Result<()> {
    let staging = sibling(dest, ".extracting").ok_or_else(|| Error::msg(format!("{} has no folder name to unpack into", dest.display())))?;
    let mut ar = zip::ZipArchive::new(BufReader::new(fs::File::open(zip_path)?))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    remove_any(&staging);
    fs::create_dir(&staging)?;
    let placed = unpack(&mut ar, &staging).and_then(|()| put_in_place(&staging, dest));
    if placed.is_err() {
        remove_any(&staging);
    }
    placed
}

fn unpack(ar: &mut zip::ZipArchive<BufReader<fs::File>>, root: &Path) -> Result<()> {
    const COPY_BUF: usize = 1 << 20;
    for i in 0..ar.len() {
        let mut entry = ar.by_index(i)?;
        let rel = crate::saves::entry_path(&entry)
            .ok_or_else(|| Error::msg(format!("unsafe path in ROM archive: {}", crate::saves::entry_label(&entry))))?;
        let out = root.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            fs::create_dir_all(p)?;
        }
        let mut file = BufWriter::with_capacity(COPY_BUF, fs::File::create(&out)?);
        std::io::copy(&mut entry, &mut file)?;
        file.flush()?;
    }
    Ok(())
}

fn put_in_place(staging: &Path, dest: &Path) -> Result<()> {
    let aside = sibling(dest, ".replaced").ok_or_else(|| Error::msg("no folder name"))?;
    let replacing = fs::symlink_metadata(dest).is_ok();
    if replacing {
        remove_any(&aside);
        fs::rename(dest, &aside)?;
    }
    if let Err(e) = fs::rename(staging, dest) {
        if replacing {
            let _ = fs::rename(&aside, dest);
        }
        return Err(e.into());
    }
    if replacing {
        remove_any(&aside); // best effort: the game is installed either way
    }
    Ok(())
}

fn sibling(path: &Path, tag: &str) -> Option<PathBuf> {
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name()?);
    name.push(tag);
    Some(path.with_file_name(name))
}

fn remove_any(path: &Path) {
    if fs::remove_file(path).is_err() {
        let _ = fs::remove_dir_all(path);
    }
}

/// Whether the file an earlier install left is all there.
fn has_size(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|m| size > 0 && m.len() == size)
}

pub async fn install_rom(
    client: &RommClient,
    rom: &Rom,
    rom_dir: &Path,
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Result<LocalRom> {
    let platform_dir = rom_dir.join(
        safe_component(&rom.platform_fs_slug)
            .ok_or_else(|| Error::msg(format!("the server gave an unsafe platform folder name ({:?}); nothing was downloaded", rom.platform_fs_slug)))?,
    );
    let folder_name = || -> Result<String> {
        let name = if rom.fs_name_no_ext.is_empty() { &rom.fs_name } else { &rom.fs_name_no_ext };
        let name = local_component(name)
            .ok_or_else(|| Error::msg(format!("the server gave an unsafe folder name for this ROM ({name:?}); nothing was downloaded")))?;
        Ok(name.to_string_lossy().into_owned())
    };
    let file_name = |name: &str| {
        local_component(name).ok_or_else(|| Error::msg(format!("the server gave an unsafe file name for this ROM ({name:?}); nothing was downloaded")))
    };
    // RomM answers with a zip it builds whenever a game has more than one file. `has_multiple_files`
    // only counts those at the top of its folder.
    let zipped = rom.has_multiple_files || rom.files.len() > 1;
    // A folder's only file is sent as it is, and keeps its own name.
    let only_in_folder = match rom.files.as_slice() {
        [f] if !zipped && (rom.has_nested_single_file || f.file_name != rom.fs_name) => Some(f),
        _ => None,
    };
    let (path, launch_path) = if zipped {
        let folder_name = folder_name()?;
        let folder = platform_dir.join(&folder_name);
        let tmp_zip = platform_dir.join(format!(".{folder_name}.download.zip"));
        client.download_rom(rom, &tmp_zip, progress).await?;
        let (z, f) = (tmp_zip.clone(), folder.clone());
        let res = tokio::task::spawn_blocking(move || extract_zip(&z, &f))
            .await
            .map_err(|e| Error::msg(e.to_string()))?;
        let _ = fs::remove_file(&tmp_zip);
        res?;
        let launch = find_launch_file(&folder)
            .ok_or_else(|| Error::msg(format!("no playable file found in {}", folder.display())))?;
        (folder, launch)
    } else if let Some(file) = only_in_folder {
        let folder_name = folder_name()?;
        let folder = platform_dir.join(&folder_name);
        let dest = folder.join(file_name(&file.file_name)?);
        if !has_size(&dest, file.file_size_bytes) {
            let tmp = platform_dir.join(format!(".{folder_name}.download"));
            client.download_rom(rom, &tmp, progress).await?;
            // Earlier versions saved this file under the folder's own name.
            if fs::symlink_metadata(&folder).is_ok_and(|m| m.is_file()) {
                fs::remove_file(&folder)?;
            }
            fs::create_dir_all(&folder)?;
            crate::fsio::rename_durable(&tmp, &dest)?;
        }
        (folder, dest)
    } else {
        let dest = platform_dir.join(file_name(&rom.fs_name)?);
        if !has_size(&dest, rom.fs_size_bytes) {
            client.download_rom(rom, &dest, progress).await?;
        }
        (dest.clone(), dest)
    };
    let stem = launch_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(LocalRom {
        rom_id: rom.id,
        name: rom.title().to_string(),
        platform_slug: rom.platform_slug.clone(),
        path,
        root: Some(rom_dir.to_path_buf()),
        launch_path,
        stem,
        cover_path: rom.path_cover_small.clone(),
        identity: None,
    })
}

pub fn ensure_removable(rom: &LocalRom, current_rom_dir: &Path) -> Result<()> {
    let root = rom.root.as_deref().unwrap_or(current_rom_dir);
    let outside = || {
        Error::msg(format!(
            "{} is not inside the ROM folder ({}), so it was not deleted. Delete it yourself if it is yours.",
            rom.path.display(),
            root.display()
        ))
    };
    let rel = rom.path.strip_prefix(root).map_err(|_| outside())?;
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(outside());
    }
    let shallowest = if rom.path.is_dir() { 2 } else { 1 };
    if rel.components().count() < shallowest {
        return Err(Error::msg(format!(
            "{} is the ROM folder or a platform folder, not a game, so it was not deleted.",
            rom.path.display()
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BiosStatus {
    Installed,
    AlreadyPresent,
    InstalledUnverified,
}

#[derive(Debug, Clone)]
pub struct BiosOutcome {
    pub file: String,
    pub status: BiosStatus,
}

impl EmuEnv {
    pub fn bios_dir(&self) -> Result<PathBuf> {
        let rule = self.profile.bios.as_ref().ok_or_else(|| Error::msg(format!("{} has no known BIOS folder", self.profile.name)))?;
        Ok(match &self.retroarch {
            Some(layout) => layout.system.clone(),
            None => self.data_root.join(&rule.dir),
        })
    }
}

pub async fn install_platform_bios(
    client: &RommClient,
    resolver: &Resolver<'_>,
    platform_slug: &str,
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Result<(PathBuf, Vec<BiosOutcome>)> {
    let platform = client
        .platforms()
        .await?
        .into_iter()
        .find(|p| p.slug == platform_slug)
        .ok_or_else(|| Error::msg(format!("no platform '{platform_slug}' on the server")))?;
    if platform.firmware.is_empty() {
        return Err(Error::msg(format!("RomM has no BIOS files for {}. Add them to the platform's bios folder on the server and rescan.", platform.title())));
    }
    let (env, _) = resolver.emu_env(&resolver.emulator_for(platform_slug)?)?;
    let dir = env.bios_dir()?;
    let outcomes = install_bios(client, &platform, &dir, progress).await?;
    Ok((dir, outcomes))
}

pub async fn install_bios(
    client: &RommClient,
    platform: &Platform,
    dest_dir: &Path,
    progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
) -> Result<Vec<BiosOutcome>> {
    let mut out = Vec::new();
    for fw in platform.firmware.iter().filter(|f| !f.missing_from_fs) {
        let name = local_component(&fw.file_name).ok_or_else(|| Error::msg(format!("unsafe firmware name: {}", fw.file_name)))?;
        let dest = dest_dir.join(name);
        let want = fw.md5_hash.to_ascii_lowercase();
        if dest.is_file() && !want.is_empty() && md5_file(&dest)? == want {
            out.push(BiosOutcome { file: fw.file_name.clone(), status: BiosStatus::AlreadyPresent });
            continue;
        }
        let side = dest.with_file_name(format!(".{}.verifying", dest.file_name().unwrap_or_default().to_string_lossy()));
        client.download_firmware(fw, &side, progress).await?;
        if want.is_empty() {
            crate::fsio::rename_durable(&side, &dest)?;
            out.push(BiosOutcome { file: fw.file_name.clone(), status: BiosStatus::InstalledUnverified });
            continue;
        }
        let got = match md5_file(&side) {
            Ok(got) => got,
            Err(e) => {
                let _ = fs::remove_file(&side);
                return Err(e.into());
            }
        };
        if got != want {
            let _ = fs::remove_file(&side);
            let kept = if dest.is_file() { " Your existing file was left as it was." } else { "" };
            return Err(Error::msg(format!(
                "{}: checksum mismatch (expected {want}, got {got}); the download was discarded.{kept}",
                fw.file_name
            )));
        }
        crate::fsio::rename_durable(&side, &dest)?;
        out.push(BiosOutcome { file: fw.file_name.clone(), status: BiosStatus::Installed });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(id: &str, root: &str) -> EmuEnv {
        EmuEnv { profile: crate::profiles::get(id).unwrap(), data_root: PathBuf::from(root), retroarch: None, core: None, xdg_config: None }
    }

    #[test]
    fn a_standalone_emulators_bios_folder_is_under_its_data() {
        assert_eq!(env("pcsx2", "/data/pcsx2").bios_dir().unwrap(), PathBuf::from("/data/pcsx2/bios"));
    }

    #[test]
    fn retroarch_keeps_bios_files_in_its_own_system_folder() {
        let root = std::path::Path::new("/ra");
        let mut e = env("retroarch", "/ra");
        e.retroarch = Some(crate::retroarch::layout(root, crate::paths::Os::Linux, &crate::paths::PathCtx::default()));
        assert_eq!(e.bios_dir().unwrap(), e.retroarch.as_ref().unwrap().system);
    }

    #[test]
    fn an_emulator_with_no_bios_rule_has_no_folder_to_name() {
        let err = env("dolphin", "/data/dolphin").bios_dir().unwrap_err().to_string();
        assert_eq!(err, "Dolphin has no known BIOS folder");
    }

    #[test]
    fn a_ps3_folder_launches_on_its_eboot_not_some_other_bin_file() {
        let t = tempfile::tempdir().unwrap();
        touch_all(
            t.path(),
            &[
                "Game/PS3_GAME/PARAM.SFO",
                "Game/PS3_GAME/USRDIR/data/ARCHIVE.BIN",
                "Game/PS3_GAME/USRDIR/EBOOT.BIN",
                "Game/PS3_GAME/USRDIR/AAA.BIN",
                "Game/dev_hdd0/game/BLUS00000/USRDIR/EBOOT.BIN", // an installed update shipped beside the disc
            ],
        );
        assert_eq!(find_launch_file(&t.path().join("Game")).unwrap(), t.path().join("Game/PS3_GAME/USRDIR/EBOOT.BIN"));
        // an installed package has no PS3_GAME folder
        let u = tempfile::tempdir().unwrap();
        touch_all(u.path(), &["NPUB30024/PARAM.SFO", "NPUB30024/USRDIR/eboot.bin", "NPUB30024/USRDIR/a.bin"]);
        assert_eq!(find_launch_file(&u.path().join("NPUB30024")).unwrap(), u.path().join("NPUB30024/USRDIR/eboot.bin"));
        // an EBOOT.BIN that is not in a USRDIR is just a .bin
        let v = tempfile::tempdir().unwrap();
        touch_all(v.path(), &["G/EBOOT.BIN", "G/Game.iso"]);
        assert_eq!(find_launch_file(&v.path().join("G")).unwrap(), v.path().join("G/Game.iso"));
    }

    #[test]
    fn launch_file_prefers_playlist_then_cue_over_bin() {
        let t = tempfile::tempdir().unwrap();
        for f in ["Game/Game (Disc 1).bin", "Game/Game (Disc 1).cue", "Game/Game.m3u", "Game/readme.txt"] {
            let p = t.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        assert_eq!(find_launch_file(&t.path().join("Game")).unwrap(), t.path().join("Game/Game.m3u"));
        fs::remove_file(t.path().join("Game/Game.m3u")).unwrap();
        assert_eq!(find_launch_file(&t.path().join("Game")).unwrap(), t.path().join("Game/Game (Disc 1).cue"));
        assert!(find_launch_file(&t.path().join("nope")).is_none());
    }


    fn touch_all(root: &Path, files: &[&str]) {
        for f in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
    }

    #[test]
    fn an_extracted_xbox_360_disc_launches_default_xex() {
        let t = tempfile::tempdir().unwrap();
        touch_all(t.path(), &["Game/Data/data0.bin", "Game/Data/data1.img", "Game/Mods/a.xex", "Game/default.xex", "Game/Zed/default.xex"]);
        assert_eq!(find_launch_file(&t.path().join("Game")).unwrap(), t.path().join("Game/default.xex"));
        let u = tempfile::tempdir().unwrap();
        touch_all(u.path(), &["G/a.bin", "G/DEFAULT.XEX"]);
        assert_eq!(find_launch_file(&u.path().join("G")).unwrap(), u.path().join("G/DEFAULT.XEX"));
    }

    #[test]
    fn xbox_360_images_and_bare_xex_files_are_launchable_without_a_default_xex() {
        let t = tempfile::tempdir().unwrap();
        touch_all(t.path(), &["Img/readme.txt", "Img/Halo 3.zar", "Img/Halo 3.iso"]);
        assert_eq!(find_launch_file(&t.path().join("Img")).unwrap(), t.path().join("Img/Halo 3.iso"));
        fs::remove_file(t.path().join("Img/Halo 3.iso")).unwrap();
        assert_eq!(find_launch_file(&t.path().join("Img")).unwrap(), t.path().join("Img/Halo 3.zar"));

        let u = tempfile::tempdir().unwrap();
        touch_all(u.path(), &["X/notes.txt", "X/game.xex"]);
        assert_eq!(find_launch_file(&u.path().join("X")).unwrap(), u.path().join("X/game.xex"));
    }

    /// The file picked from a game folder holding `files`, each with its text.
    fn picked(files: &[(&str, &str)]) -> String {
        let t = tempfile::tempdir().unwrap();
        let game = t.path().join("Game");
        for (f, text) in files {
            let p = game.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        let launch = find_launch_file(&game).unwrap();
        launch.strip_prefix(&game).unwrap().to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn a_manual_or_note_never_beats_the_game() {
        assert_eq!(picked(&[("Game (Manual).pdf", ""), ("Game.sfc", "")]), "Game.sfc");
        assert_eq!(picked(&[("README.md", ""), ("sonic.md", "")]), "sonic.md");
        assert_eq!(picked(&[("aaa.txt", ""), ("cover.png", ""), ("zelda.z64", "")]), "zelda.z64");
        assert_eq!(picked(&[("aaa.pdf", ""), ("game.unheard-of", "")]), "game.unheard-of");
        assert_eq!(picked(&[("cart.p8.png", ""), ("manual.pdf", "")]), "cart.p8.png");
        assert_eq!(picked(&[("manual.pdf", "")]), "manual.pdf", "something is still returned");
    }

    #[test]
    fn a_hack_update_or_dlc_never_beats_the_base_game() {
        assert_eq!(picked(&[("hack/redux.z64", ""), ("zelda.z64", "")]), "zelda.z64");
        assert_eq!(picked(&[("Updates/v1.nsp", ""), ("dlc/a.nsp", ""), ("zelda.nsp", "")]), "zelda.nsp");
        assert_eq!(picked(&[("Hacks/redux.iso", ""), ("zelda.z64", "")]), "zelda.z64", "even a disc image");
        assert_eq!(picked(&[("mods/default.xex", ""), ("game.iso", "")]), "game.iso", "even a boot file");
        assert_eq!(picked(&[("aaa/bonus.z64", ""), ("zelda.z64", "")]), "zelda.z64", "the nearest the top");
        assert_eq!(picked(&[("hack/redux.z64", ""), ("readme.txt", "")]), "hack/redux.z64", "the only game there is");
        assert_eq!(picked(&[("modern/game.z64", ""), ("x/y/z.z64", "")]), "modern/game.z64", "`modern` is not `mod`");
    }

    #[test]
    fn a_switch_update_or_dlc_beside_the_game_never_beats_it() {
        // sorted by name alone, each of these would lose to the file beside it
        let flat = [("G [0100F2C0115B6800][v65536].nsp", ""), ("G [0100F2C0115B7001].nsp", ""), ("Z [0100F2C0115B6000][v0].nsp", "")];
        assert_eq!(picked(&flat), "Z [0100F2C0115B6000][v0].nsp");
        assert_eq!(picked(&[("A [UPD].nsp", ""), ("B [DLC].nsp", ""), ("Game.nsp", "")]), "Game.nsp");
        assert_eq!(picked(&[("A.nsp", ""), ("Game.xci", "")]), "Game.xci");
        // RomM's own playlist names all of them; it isn't a set of discs
        assert_eq!(picked(&[("G.m3u", "A [UPD].nsp\nGame.nsp\n"), ("A [UPD].nsp", ""), ("Game.nsp", "")]), "Game.nsp");
    }

    #[test]
    fn a_playlist_is_launched_only_for_a_set_of_discs_or_a_track_sheet() {
        let cases: &[(&[(&str, &str)], &str)] = &[
            (&[("G.m3u", "d1.chd\nd2.chd\n"), ("d1.chd", ""), ("d2.chd", "")], "G.m3u"),
            (&[("G.m3u", "\u{feff}#x\r\n.hidden\\d1.cue\r\n.hidden\\d2.cue\r\n"), (".hidden/d1.cue", "")], "G.m3u"),
            (&[("G.m3u", "a.d64\nb.d64\n"), ("a.d64", ""), ("b.d64", "")], "G.m3u"),
            (&[("G.m3u", "g.chd\nmanual.pdf\nupdate/u.chd\n"), ("g.chd", ""), ("manual.pdf", ""), ("update/u.chd", "")], "g.chd"),
            (&[("G.m3u", "g (Europe).sfc\ng (USA).sfc\n"), ("g (Europe).sfc", ""), ("g (USA).sfc", "")], "g (Europe).sfc"),
            (&[("G.m3u", "game.iso\n"), ("game.iso", "")], "game.iso"),
            (&[("G.m3u", "g.cue\n"), ("g.cue", ""), ("g.bin", "")], "G.m3u"),
            (&[("G.m3u", "disc.gdi\n"), ("disc.gdi", ""), ("track01.bin", "")], "G.m3u"),
            (&[("G.m3u", "g.bin\nmanual.pdf\n"), ("g.bin", ""), ("manual.pdf", "")], "g.bin"),
            (&[("G.m3u", "art.pdf\ng.cue\n"), ("art.pdf", ""), ("g.cue", "")], "g.cue"),
        ];
        for (files, want) in cases {
            assert_eq!(picked(files), *want, "{files:?}");
        }
    }

    fn installed(root: Option<&Path>, path: &Path) -> LocalRom {
        LocalRom { rom_id: 1, path: path.to_path_buf(), root: root.map(Path::to_path_buf), ..Default::default() }
    }

    #[test]
    fn a_game_inside_the_rom_folder_may_be_uninstalled() {
        let t = tempfile::tempdir().unwrap();
        touch_all(t.path(), &["psx/Game/Game.m3u", "psx/Game.iso", "psx/sub/Deep.iso"]);
        for p in ["psx/Game", "psx/Game.iso", "psx/sub/Deep.iso"] {
            ensure_removable(&installed(Some(t.path()), &t.path().join(p)), Path::new("/unrelated")).unwrap_or_else(|e| panic!("{p}: {e}"));
        }
    }

    #[test]
    fn the_rom_folder_and_a_platform_folder_are_never_a_game() {
        let t = tempfile::tempdir().unwrap();
        touch_all(t.path(), &["psx/Game/Game.m3u"]);
        for p in [t.path().to_path_buf(), t.path().join("psx"), t.path().join("psx/")] {
            let e = ensure_removable(&installed(Some(t.path()), &p), t.path()).unwrap_err().to_string();
            assert!(e.contains("not a game"), "{}: {e}", p.display());
        }
    }

    #[test]
    fn a_path_that_climbs_out_or_points_elsewhere_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        touch_all(t.path(), &["psx/Game/Game.m3u"]);
        touch_all(other.path(), &["Documents/a.txt"]);
        let climbing = t.path().join("psx/../..");
        let up_and_down = t.path().join("../elsewhere");
        for p in [climbing, up_and_down, other.path().join("Documents"), PathBuf::from("/"), PathBuf::from("relative/game")] {
            let e = ensure_removable(&installed(Some(t.path()), &p), t.path()).unwrap_err().to_string();
            assert!(e.contains("not inside the ROM folder"), "{}: {e}", p.display());
        }
    }

    #[test]
    fn an_install_is_judged_against_the_folder_it_was_made_in_not_the_one_set_since() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        touch_all(old.path(), &["psx/Game/Game.m3u"]);
        ensure_removable(&installed(Some(old.path()), &old.path().join("psx/Game")), new.path()).unwrap();
        let e = ensure_removable(&installed(None, &old.path().join("psx/Game")), new.path()).unwrap_err().to_string();
        assert!(e.contains("not inside the ROM folder"), "{e}");
        ensure_removable(&installed(None, &old.path().join("psx/Game")), old.path()).unwrap();
    }

    #[test]
    fn a_file_directly_in_the_rom_folder_is_still_removable_but_a_folder_there_is_not() {
        let t = tempfile::tempdir().unwrap();
        touch_all(t.path(), &["Loose.iso", "Folder/a.bin"]);
        ensure_removable(&installed(Some(t.path()), &t.path().join("Loose.iso")), t.path()).unwrap();
        assert!(ensure_removable(&installed(Some(t.path()), &t.path().join("Folder")), t.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_platform_folder_that_is_a_symlink_to_another_disk_still_works() {
        let t = tempfile::tempdir().unwrap();
        let disk = tempfile::tempdir().unwrap();
        touch_all(disk.path(), &["Game/Game.m3u"]);
        std::os::unix::fs::symlink(disk.path(), t.path().join("psx")).unwrap();
        ensure_removable(&installed(Some(t.path()), &t.path().join("psx/Game")), t.path()).unwrap();
    }
}
