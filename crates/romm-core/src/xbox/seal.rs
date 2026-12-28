//! Xbox save signatures, and moving them between consoles.
//!
//! A game signs its saves with a key the kernel makes for it. xemu runs a retail kernel; hakuX, the
//! Android emulator Argosy syncs, gives every game an all-zero title key. Argosy uploads hakuX's files
//! as they are, so hakuX's form is what the server holds, and this app converts at the xemu boundary:
//! retail → hakuX when a save is read out of the disk image, hakuX → retail when one is written in.
//!
//! Only signatures that verify under the source console's keys are rewritten (the search is Sigil's), so
//! a save already in the destination's form passes through byte for byte.

use std::ffi::CString;
use std::io::{Cursor, Read, Write};
use std::path::Path;

use sigil_sys as ffi;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{XboxError, XboxResult, MAX_EXPORT_BYTES};
use crate::saves::MAX_ARCHIVE_ENTRIES;

pub type Key = [u8; ffi::SIGIL_XBOX_KEY];

/// Sigil's `SIGIL_SAVE_ENTRY_MAX`: a longer path can't be handed to it, so that file travels as it is.
const SIGIL_NAME_MAX: usize = 256;

/// The hard-drive key every hakuX install is made with (hakuX `native/kernel/ex.c`, `k_legacy_hd_key`).
pub const HAKUX_HD_KEY: Key = *b"0000000001\x00\x50\xF2\x00\x00\x01";

/// What a game signs its saves with on one console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Console {
    pub title: Key,
    /// `None` when the console's EEPROM couldn't be read: console-locked signatures can't be told or made.
    pub hd: Option<Key>,
}

/// The two consoles a game's save moves between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
    pub xemu: Console,
    pub hakux: Console,
}

impl Keys {
    /// `signature_key` is the 32 hex digits of the game's XBE certificate; `None` if it isn't that.
    pub fn new(signature_key: &str, eeprom: &Path) -> Option<Keys> {
        let signature_key = parse_key(signature_key)?;
        let mut title = [0u8; ffi::SIGIL_XBOX_KEY];
        unsafe { ffi::sigil_xbox_title_key(signature_key.as_ptr(), title.as_mut_ptr()) };
        Some(Keys {
            xemu: Console { title, hd: eeprom_hd_key(eeprom) },
            hakux: Console { title: [0; ffi::SIGIL_XBOX_KEY], hd: Some(HAKUX_HD_KEY) },
        })
    }
}

fn parse_key(hex: &str) -> Option<Key> {
    if hex.len() != 2 * ffi::SIGIL_XBOX_KEY || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0u8; ffi::SIGIL_XBOX_KEY];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

fn eeprom_hd_key(path: &Path) -> Option<Key> {
    let image = std::fs::read(path).ok()?;
    let mut key = [0u8; ffi::SIGIL_XBOX_KEY];
    unsafe { ffi::sigil_xbox_eeprom_key(image.as_ptr(), image.len(), key.as_mut_ptr()) }.then_some(key)
}

#[derive(Debug)]
pub struct Resigned {
    /// The save zip, the very bytes given when nothing needed signing again.
    pub zip: Vec<u8>,
    pub changed: bool,
    /// Files holding bytes no signature accounts for: unsigned, or signed somewhere this doesn't look.
    pub unaccounted: Vec<String>,
}

/// Re-signs the save zip `zip` (entries under `<TITLE ID>/`) from one console's keys to another's.
pub fn resign_zip(zip: &[u8], from: &Console, to: &Console) -> XboxResult<Resigned> {
    let mut archive = ZipArchive::new(Cursor::new(zip))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(bad(format!("it has {} entries", archive.len())));
    }
    let mut budget = MAX_EXPORT_BYTES;
    let mut files: Vec<(usize, CString, Vec<u8>)> = Vec::new();
    let mut too_long = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name().map_err(|e| bad(format!("entry {i} has a name that can't be read ({e})")))?.into_owned();
        if entry.is_dir() || name.ends_with('/') {
            continue;
        }
        // Sigil tells the console's own files and a few games' by their place in the drive's tree.
        let Some((title, rest)) = name.split_once('/') else { continue };
        let drive_path = format!("UDATA/{}/{rest}", title.to_ascii_lowercase());
        if drive_path.len() >= SIGIL_NAME_MAX {
            too_long.push(drive_path);
            continue;
        }
        let drive_name = CString::new(drive_path)
            .map_err(|_| bad(format!("entry {name:?} has an unsafe path")))?;
        let mut data = Vec::new();
        entry.by_ref().take(budget.saturating_add(1)).read_to_end(&mut data)?;
        budget = budget.checked_sub(data.len() as u64).ok_or_else(|| bad("it is too large".into()))?;
        files.push((i, drive_name, data));
    }

    let before: Vec<Vec<u8>> = files.iter().map(|f| f.2.clone()).collect();
    let raw: Vec<ffi::romm_xbox_file> = files
        .iter_mut()
        .map(|(_, name, data)| ffi::romm_xbox_file { name: name.as_ptr(), data: data.as_mut_ptr(), len: data.len() })
        .collect();
    let mut loose = vec![0u8; raw.len()];
    let mut locked = 0usize;
    let hd = |c: &Console| c.hd.as_ref().map_or(std::ptr::null(), |k| k.as_ptr());
    // SAFETY: every pointer is into `files`, `from`, `to` or `loose`, all alive and unmoved for the call,
    // and each length is its buffer's.
    let rc = unsafe {
        ffi::romm_xbox_reseal(
            raw.as_ptr(),
            raw.len(),
            from.title.as_ptr(),
            hd(from),
            to.title.as_ptr(),
            hd(to),
            &mut locked,
            loose.as_mut_ptr(),
        )
    };
    match rc {
        ffi::SIGIL_OK => {}
        ffi::SIGIL_ERR_NEEDS_KEY => {
            return Err(XboxError::Fatx(
                "this save is locked to the console that made it, and xemu's eeprom.bin couldn't be read to lock it to yours".into(),
            ))
        }
        _ => return Err(XboxError::Fatx(format!("the save couldn't be signed again (sigil error {rc})"))),
    }

    let mut unaccounted: Vec<String> =
        files.iter().zip(&loose).filter(|(_, l)| **l != 0).map(|(f, _)| f.1.to_string_lossy().into_owned()).collect();
    unaccounted.append(&mut too_long);
    if files.iter().zip(&before).all(|(f, old)| f.2 == *old) {
        return Ok(Resigned { zip: zip.to_vec(), changed: false, unaccounted });
    }

    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    let mut next = files.iter().peekable();
    for i in 0..archive.len() {
        match next.next_if(|f| f.0 == i) {
            Some((_, _, data)) => {
                let entry = archive.by_index(i)?;
                let name = entry.name().map_err(|e| bad(e.to_string()))?.into_owned();
                let mut options = zip::write::SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
                if let Some(t) = entry.last_modified() {
                    options = options.last_modified_time(t);
                }
                drop(entry);
                out.start_file(name, options)?;
                out.write_all(data)?;
            }
            None => out.raw_copy_file(archive.by_index_raw(i)?)?,
        }
    }
    Ok(Resigned { zip: out.finish()?.into_inner(), changed: true, unaccounted })
}

fn bad(why: String) -> XboxError {
    XboxError::Fatx(format!("the save zip can't be signed again: {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unit::content_hash;

    // Sigil's own fixtures (tests/unit_xbox_seal.c): the retail title key for signature key 10..1F,
    // and a revision 1.0 EEPROM whose hard-drive key counts up from 0x40.
    const SIGNATURE_KEY: &str = "101112131415161718191A1B1C1D1E1F";
    const RETAIL_TITLE: Key = [0x5D, 0x95, 0x94, 0x51, 0x18, 0xEC, 0x31, 0x68, 0x25, 0x75, 0x91, 0xA4, 0x96, 0x50, 0x99, 0xB7];
    const EEPROM: [u8; 48] = [
        0x13, 0xF7, 0xCD, 0x04, 0xA5, 0x83, 0x0D, 0xD0, 0x1D, 0x44, 0xE6, 0xA7, 0x59, 0xD4, 0x40, 0x47, 0xC1, 0x68, 0x7E, 0xD0,
        0x19, 0xD1, 0x6D, 0x63, 0x95, 0x29, 0x71, 0x03, 0x9E, 0x92, 0xAB, 0x18, 0x12, 0xF6, 0x85, 0x08, 0x03, 0x2B, 0x9F, 0x22,
        0xFE, 0x22, 0xE1, 0xBF, 0x4F, 0x28, 0x47, 0x22,
    ];

    fn sha1(data: &[u8]) -> [u8; 20] {
        let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
        let mut msg = data.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
        for chunk in msg.chunks(64) {
            let mut w = [0u32; 80];
            for i in 0..80 {
                w[i] = if i < 16 {
                    u32::from_be_bytes(chunk[4 * i..4 * i + 4].try_into().unwrap())
                } else {
                    (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1)
                };
            }
            let [mut a, mut b, mut c, mut d, mut e] = h;
            for (i, word) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | (!b & d), 0x5A827999),
                    20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                    _ => (b ^ c ^ d, 0xCA62C1D6),
                };
                let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
                (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
            }
            for (s, v) in h.iter_mut().zip([a, b, c, d, e]) {
                *s = s.wrapping_add(v);
            }
        }
        let mut out = [0u8; 20];
        for (i, v) in h.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
        }
        out
    }

    fn hmac(key: &[u8], data: &[u8]) -> [u8; 20] {
        let pad = |x: u8| {
            let mut block = [x; 64];
            for (b, k) in block.iter_mut().zip(key) {
                *b ^= k;
            }
            block.to_vec()
        };
        sha1(&[pad(0x5C), sha1(&[pad(0x36), data.to_vec()].concat()).to_vec()].concat())
    }

    fn body() -> Vec<u8> {
        (0..256u32).map(|i| (i * 7) as u8).collect()
    }

    /// A save file signed at its end, as a console with these keys writes it.
    fn signed(title: &Key, lock: Option<&Key>) -> Vec<u8> {
        let mut sig = hmac(title, &body());
        if let Some(hd) = lock {
            sig = hmac(hd, &sig);
        }
        [body(), sig.to_vec()].concat()
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn file(zip: &[u8], name: &str) -> Vec<u8> {
        let mut z = ZipArchive::new(Cursor::new(zip)).unwrap();
        let mut out = Vec::new();
        z.by_name(name).unwrap().read_to_end(&mut out).unwrap();
        out
    }

    fn keys(with_eeprom: bool) -> Keys {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eeprom.bin");
        if with_eeprom {
            let mut image = [0u8; 256];
            image[..48].copy_from_slice(&EEPROM);
            std::fs::write(&path, image).unwrap();
        }
        Keys::new(SIGNATURE_KEY, &path).unwrap()
    }

    const NAME: &str = "4D530004/slot/save.bin";

    #[test]
    fn the_consoles_keys_are_the_games_retail_key_and_the_eeproms_drive_key() {
        let k = keys(true);
        assert_eq!(k.xemu.title, RETAIL_TITLE);
        assert_eq!(k.xemu.hd, Some(std::array::from_fn(|i| 0x40 + i as u8)));
        assert_eq!(k.hakux, Console { title: [0; 16], hd: Some(HAKUX_HD_KEY) });
        assert_eq!(keys(false).xemu.hd, None);
        assert!(Keys::new("", Path::new("x")).is_none() && Keys::new(&"zz".repeat(16), Path::new("x")).is_none());
    }

    #[test]
    fn a_save_crosses_from_hakux_to_xemu_and_back_byte_for_byte() {
        let k = keys(true);
        let theirs = zip_of(&[(NAME, &signed(&[0; 16], None))]);

        let ours = resign_zip(&theirs, &k.hakux, &k.xemu).unwrap();
        assert!(ours.changed && ours.unaccounted.is_empty());
        assert_eq!(file(&ours.zip, NAME), signed(&RETAIL_TITLE, None));

        let back = resign_zip(&ours.zip, &k.xemu, &k.hakux).unwrap();
        assert!(back.changed);
        assert_eq!(file(&back.zip, NAME), signed(&[0; 16], None));
        assert_eq!(content_hash(&back.zip), content_hash(&theirs));
    }

    #[test]
    fn a_save_already_in_the_destinations_form_is_left_as_it_is() {
        let k = keys(true);
        let retail = zip_of(&[(NAME, &signed(&RETAIL_TITLE, None))]);
        let out = resign_zip(&retail, &k.hakux, &k.xemu).unwrap();
        assert!(!out.changed);
        assert_eq!(out.zip, retail);
    }

    #[test]
    fn an_unsigned_file_travels_unchanged_and_is_named() {
        let k = keys(true);
        let plain = zip_of(&[("4D530004/options.dat", &body())]);
        let out = resign_zip(&plain, &k.hakux, &k.xemu).unwrap();
        assert!(!out.changed);
        assert_eq!(out.zip, plain);
        assert_eq!(out.unaccounted, ["UDATA/4d530004/options.dat"]);
    }

    #[test]
    fn a_path_too_long_for_sigil_travels_as_it_is_without_failing_the_save() {
        let k = keys(true);
        let long = format!("4D530004/{}", "d/".repeat(130) + "save.bin");
        let theirs = zip_of(&[(&long, &signed(&[0; 16], None)), (NAME, &signed(&[0; 16], None))]);
        let out = resign_zip(&theirs, &k.hakux, &k.xemu).unwrap();
        assert_eq!(file(&out.zip, NAME), signed(&RETAIL_TITLE, None));
        assert_eq!(file(&out.zip, &long), signed(&[0; 16], None));
        assert_eq!(out.unaccounted.len(), 1);
    }

    #[test]
    fn a_console_locked_save_is_locked_to_the_destination_or_refused() {
        let k = keys(true);
        let theirs = zip_of(&[(NAME, &signed(&[0; 16], Some(&HAKUX_HD_KEY)))]);
        let out = resign_zip(&theirs, &k.hakux, &k.xemu).unwrap();
        assert_eq!(file(&out.zip, NAME), signed(&RETAIL_TITLE, k.xemu.hd.as_ref()));

        let err = resign_zip(&theirs, &k.hakux, &keys(false).xemu).unwrap_err().to_string();
        assert!(err.contains("eeprom.bin"), "{err}");
    }
}
