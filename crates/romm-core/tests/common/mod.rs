#![allow(dead_code)]

use std::path::Path;

use romm_core::report::TransferReport;
use romm_core::xbox::{BlockRead, BlockWrite, XboxError, XboxResult};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// What the tests ask of a finished transfer; the app itself reads the lists directly.
pub trait ReportExt {
    /// Nothing failed and nothing is waiting for the user to decide.
    fn is_clean(&self) -> bool;
    fn conflict_names(&self) -> Vec<&str>;
}

impl ReportExt for TransferReport {
    fn is_clean(&self) -> bool {
        self.failed.is_empty() && self.conflicts.is_empty()
    }

    fn conflict_names(&self) -> Vec<&str> {
        self.conflicts.iter().map(|c| c.file_name.as_str()).collect()
    }
}

/// A disk held in memory, for tests that build or read a FATX volume without a file.
pub struct MemDisk(pub Vec<u8>);

impl BlockRead for MemDisk {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> XboxResult<()> {
        let end = off.checked_add(buf.len() as u64).filter(|&e| e <= self.0.len() as u64);
        let Some(end) = end else { return Err(XboxError::Fatx("read past the end of the disk".into())) };
        buf.copy_from_slice(&self.0[off as usize..end as usize]);
        Ok(())
    }
}

impl BlockWrite for MemDisk {
    fn write_at(&mut self, off: u64, data: &[u8]) -> XboxResult<()> {
        let end = off.checked_add(data.len() as u64).filter(|&e| e <= self.0.len() as u64);
        let Some(end) = end else { return Err(XboxError::Fatx("write past the end of the disk".into())) };
        self.0[off as usize..end as usize].copy_from_slice(data);
        Ok(())
    }
}

pub const PSP_HASH: &str = "fa53bdf2019e7a46ab7b2b16b22cf712";
pub const GC_HASH: &str = "3ca1d87afcdb9dd507f5c31aba7a45ab";

pub fn sfo(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut keys = Vec::new();
    let mut key_offsets = Vec::new();
    for (k, _) in entries {
        key_offsets.push(keys.len() as u16);
        keys.extend_from_slice(k.as_bytes());
        keys.push(0);
    }
    while keys.len() % 4 != 0 {
        keys.push(0);
    }
    let mut data = Vec::new();
    let mut data_offsets = Vec::new();
    let mut lens = Vec::new();
    for (_, v) in entries {
        data_offsets.push(data.len() as u32);
        data.extend_from_slice(v.as_bytes());
        data.push(0);
        lens.push(v.len() as u32 + 1);
    }
    let mut index = Vec::new();
    for i in 0..entries.len() {
        index.extend_from_slice(&key_offsets[i].to_le_bytes());
        index.extend_from_slice(&0x0204u16.to_le_bytes());
        index.extend_from_slice(&lens[i].to_le_bytes());
        index.extend_from_slice(&lens[i].to_le_bytes());
        index.extend_from_slice(&data_offsets[i].to_le_bytes());
    }
    let key_start = 20 + index.len() as u32;
    let data_start = key_start + keys.len() as u32;
    let mut out = b"\0PSF".to_vec();
    for v in [0x101u32, key_start, data_start, entries.len() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend(index);
    out.extend(keys);
    out.extend(data);
    out
}

pub fn psp_save_sfo() -> Vec<u8> {
    sfo(&[("SAVEDATA_PARAMS", "xxxxxxxx"), ("SAVEDATA_FILE_LIST", "yyyyyyyy"), ("TITLE", "Save")])
}

pub fn psp_install_sfo() -> Vec<u8> {
    sfo(&[("TITLE", "Installed game data"), ("DISC_ID", "ULUS10064")])
}

pub fn write(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

pub fn psp_memory_stick(ms: &Path) {
    write(ms, "PSP/SAVEDATA/ULUS10064DATA00/PARAM.SFO", &psp_save_sfo());
    write(ms, "PSP/SAVEDATA/ULUS10064DATA00/DATA.BIN", &[b'A'; 300]);
    write(ms, "PSP/SAVEDATA/ULUS10064DATA00/ICON0.PNG", &b"png".repeat(50));
    write(ms, "PSP/SAVEDATA/ULUS10064SETTINGS/PARAM.SFO", &psp_save_sfo());
    write(ms, "PSP/SAVEDATA/ULUS10064SETTINGS/OPT.BIN", &[b'B'; 120]);
    write(ms, "PSP/SAVEDATA/ULUS10064/PARAM.SFO", &psp_install_sfo());
    write(ms, "PSP/SAVEDATA/ULUS10064/DATA.BIN", &[b'I'; 500]);
    write(ms, "PSP/SAVEDATA/ULES00001DATA00/PARAM.SFO", &psp_save_sfo());
    write(ms, "PSP/SAVEDATA/ULES00001DATA00/DATA.BIN", &[b'Z'; 100]);
}

pub fn zip_entries(bytes: &[u8]) -> Vec<String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
    v.sort();
    v
}

pub fn gci(gamecode: &[u8; 4], maker: &[u8; 2], name: &str, blocks: u16, fill: u8) -> Vec<u8> {
    let mut h = vec![0u8; 0x40];
    h[0..4].copy_from_slice(gamecode);
    h[4..6].copy_from_slice(maker);
    h[6] = 0xFF;
    h[8..8 + name.len()].copy_from_slice(name.as_bytes());
    h[0x28..0x2C].copy_from_slice(&0x1234_5678u32.to_be_bytes());
    h[0x34] = 4;
    h[0x36..0x38].copy_from_slice(&5u16.to_be_bytes());
    h[0x38..0x3A].copy_from_slice(&blocks.to_be_bytes());
    h[0x3A..0x3C].copy_from_slice(&0xFFFFu16.to_be_bytes());
    h.extend(std::iter::repeat_n(fill, blocks as usize * 0x2000));
    h
}

pub fn dolphin_gc_folder(root: &Path) {
    write(root, "GC/USA/Card A/01-GALE-gzle.gci", &gci(b"GALE", b"01", "melee_save", 3, 0x11));
    write(root, "GC/USA/Card A/01-GALE-opts.gci", &gci(b"GALE", b"01", "melee_opts", 1, 0x22));
    write(root, "GC/USA/Card A/01-GZLE-zelda.gci", &gci(b"GZLE", b"01", "zelda_save", 2, 0x33));
}

pub fn ps1_card(saves: &[(&str, usize)]) -> Vec<u8> {
    let mut card = vec![0u8; 128 * 1024];
    card[0..2].copy_from_slice(b"MC");
    for frame in 1..16 {
        card[frame * 128] = 0xA0;
        card[frame * 128 + 8..frame * 128 + 10].copy_from_slice(&[0xFF, 0xFF]);
    }
    let mut block = 1usize;
    for (name, blocks) in saves {
        for i in 0..*blocks {
            let fr = (block + i) * 128;
            let state: u32 = if i == 0 { 0x51 } else if i == blocks - 1 { 0x53 } else { 0x52 };
            let link: u16 = if i == blocks - 1 { 0xFFFF } else { (block + i) as u16 };
            card[fr..fr + 4].copy_from_slice(&state.to_le_bytes());
            let size: u32 = if i == 0 { (*blocks as u32) * 8192 } else { 0 };
            card[fr + 4..fr + 8].copy_from_slice(&size.to_le_bytes());
            card[fr + 8..fr + 10].copy_from_slice(&link.to_le_bytes());
            if i == 0 {
                card[fr + 10..fr + 10 + name.len()].copy_from_slice(name.as_bytes());
            }
        }
        block += blocks;
    }
    for f in 16..1024usize {
        card[f * 128] = ((f * 7) & 0xFF) as u8;
    }
    card
}

pub fn wii_title(root: &Path) {
    write(root, "Wii/title/00010000/52534245/data/rs_save.dat", &[b's'; 64]);
    write(root, "Wii/title/00010000/52534245/data/banner.bin", &[b'b'; 32]);
}

const N3DS_SD: &str = "sdmc/Nintendo 3DS/00000000000000000000000000000000/00000000000000000000000000000000/";

pub fn azahar_sdmc(root: &Path) {
    write(root, &format!("{N3DS_SD}title/00040000/0017c400/data/00000001/save.bin"), &[b'3'; 128]);
    write(root, &format!("{N3DS_SD}title/00040000/0017c400/data/00000001.metadata"), &[b'm'; 16]);
    write(root, &format!("{N3DS_SD}extdata/00000000/000017C4/user.bin"), &[b'e'; 64]);
    write(root, &format!("{N3DS_SD}title/00040000/0017c400/content/00000000.app"), &b"installed".repeat(9));
    write(root, &format!("{N3DS_SD}title/00040000/00033500/data/00000001/other.bin"), &[b'o'; 8]);
}

fn both_u32(v: u32) -> [u8; 8] {
    let mut o = [0u8; 8];
    o[..4].copy_from_slice(&v.to_le_bytes());
    o[4..].copy_from_slice(&v.to_be_bytes());
    o
}

fn both_u16(v: u16) -> [u8; 4] {
    let mut o = [0u8; 4];
    o[..2].copy_from_slice(&v.to_le_bytes());
    o[2..].copy_from_slice(&v.to_be_bytes());
    o
}

fn iso_record(extent: u32, size: u32, is_dir: bool, name: &[u8]) -> Vec<u8> {
    let mut len = 33 + name.len();
    if len % 2 == 1 {
        len += 1;
    }
    let mut r = vec![0u8; len];
    r[0] = len as u8;
    r[2..10].copy_from_slice(&both_u32(extent));
    r[10..18].copy_from_slice(&both_u32(size));
    r[18..25].copy_from_slice(&[126, 1, 1, 0, 0, 0, 0]);
    r[25] = if is_dir { 2 } else { 0 };
    r[28..32].copy_from_slice(&both_u16(1));
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

pub fn iso9660(files: &[(&str, &[u8])]) -> Vec<u8> {
    const S: usize = 2048;
    let root_extent = 18u32;
    let mut dir = iso_record(root_extent, S as u32, true, &[0]);
    dir.extend(iso_record(root_extent, S as u32, true, &[1]));
    let mut next = root_extent + 1;
    let mut placed = Vec::new();
    for (name, data) in files {
        dir.extend(iso_record(next, data.len() as u32, false, format!("{name};1").as_bytes()));
        placed.push((next, *data));
        next += (data.len().div_ceil(S)).max(1) as u32;
    }
    assert!(dir.len() <= S, "the root directory must fit one sector");

    let total = next as usize;
    let mut img = vec![0u8; total * S];
    let pvd = &mut img[16 * S..17 * S];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[8..40].fill(b' ');
    pvd[40..72].fill(b' ');
    pvd[40..44].copy_from_slice(b"TEST");
    pvd[80..88].copy_from_slice(&both_u32(total as u32));
    pvd[120..124].copy_from_slice(&both_u16(1));
    pvd[124..128].copy_from_slice(&both_u16(1));
    pvd[128..132].copy_from_slice(&both_u16(S as u16));
    pvd[132..140].copy_from_slice(&both_u32(10));
    pvd[156..190].copy_from_slice(&iso_record(root_extent, S as u32, true, &[0])[..34]);
    pvd[881] = 1;
    let term = &mut img[17 * S..18 * S];
    term[0] = 0xFF;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;
    img[18 * S..18 * S + dir.len()].copy_from_slice(&dir);
    for (extent, data) in placed {
        let at = extent as usize * S;
        img[at..at + data.len()].copy_from_slice(data);
    }
    img
}

pub fn psp_disc(serial_with_dash: &str) -> Vec<u8> {
    iso9660(&[("UMD_DATA.BIN", format!("{serial_with_dash}|0000000000000000|0001|G").as_bytes())])
}

pub const VMU_CLAIMED_HASH: &str = "d03449138a9bbd350f60966f3cce1fc6";

pub fn vmu(saves: &[(&str, &[u8])]) -> Vec<u8> {
    const B: usize = 512;
    let stamp = [0x20u8, 0x26, 0x10, 0x29, 0x12, 0, 0, 0];
    let mut img = vec![0u8; 256 * B];
    let put16 = |img: &mut Vec<u8>, at: usize, v: u16| img[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let r = 255 * B;
    img[r..r + 16].fill(0x55);
    img[r + 0x30..r + 0x38].copy_from_slice(&stamp);
    put16(&mut img, r + 0x46, 254); // FAT block
    put16(&mut img, r + 0x48, 1); // FAT size
    put16(&mut img, r + 0x4A, 253); // directory block
    put16(&mut img, r + 0x4C, 13); // directory size
    put16(&mut img, r + 0x4E, 0);
    put16(&mut img, r + 0x50, 200); // user blocks

    let mut fat = [0xFFFCu16; 256];
    fat[255] = 0xFFFA;
    fat[254] = 0xFFFA;
    for b in (242..=253).rev() {
        fat[b] = (b - 1) as u16;
    }
    fat[241] = 0xFFFA;
    let mut next = 0usize;
    let mut entries = Vec::new();
    for (name, data) in saves {
        let n = data.len().div_ceil(B);
        let blocks: Vec<usize> = (next..next + n).collect();
        next += n;
        for (i, b) in blocks.iter().enumerate() {
            fat[*b] = if i + 1 < n { blocks[i + 1] as u16 } else { 0xFFFA };
            let chunk = &data[i * B..((i + 1) * B).min(data.len())];
            img[b * B..b * B + chunk.len()].copy_from_slice(chunk);
        }
        entries.push((*name, blocks[0], n));
    }
    for (i, v) in fat.iter().enumerate() {
        put16(&mut img, 254 * B + i * 2, *v);
    }
    for (i, (name, first, n)) in entries.iter().enumerate() {
        let o = 253 * B + i * 32;
        img[o] = 0x33;
        put16(&mut img, o + 2, *first as u16);
        img[o + 4..o + 4 + name.len()].copy_from_slice(name.as_bytes());
        img[o + 16..o + 24].copy_from_slice(&stamp);
        put16(&mut img, o + 0x18, *n as u16);
    }
    img
}

pub fn vmu_with_both() -> Vec<u8> {
    vmu(&[("MYGAME_SAV", &[7u8; 1024]), ("OTHER_SAV", &[9u8; 512])])
}

pub fn vmu_before_play() -> Vec<u8> {
    vmu(&[("OTHER_SAV", &[9u8; 512])])
}

pub mod qemu {
    use std::path::Path;
    use std::process::Command;

    fn runs(tool: &str) -> bool {
        Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
    }

    fn installed() -> bool {
        static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *INSTALLED.get_or_init(|| runs("qemu-img") && runs("qemu-io"))
    }

    pub fn require() -> bool {
        if installed() {
            return true;
        }
        let strict = std::env::var_os("CI").is_some() || std::env::var_os("ROMM_REQUIRE_QEMU").is_some();
        assert!(!strict, "the QEMU tools (qemu-img, qemu-io) are not installed, and this run may not skip what needs them: install qemu-utils");
        static NOTED: std::sync::Once = std::sync::Once::new();
        NOTED.call_once(|| eprintln!("SKIPPED: the QEMU tools (qemu-img, qemu-io) are not installed, so there is no independent judge of the image"));
        false
    }

    pub fn check(img: &Path) -> Result<(), String> {
        let out = Command::new("qemu-img").args(["check", "-f", "qcow2"]).arg(img).output().map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        if out.status.success() && text.contains("No errors were found") {
            Ok(())
        } else {
            Err(format!("qemu-img check ({}):\n{text}", out.status))
        }
    }

    pub fn to_raw(img: &Path, raw: &Path) {
        let st = Command::new("qemu-img").args(["convert", "-f", "qcow2", "-O", "raw"]).arg(img).arg(raw).status().unwrap();
        assert!(st.success(), "qemu-img convert failed");
    }

    pub fn same_disk(raw: &Path, img: &Path) -> Result<(), String> {
        let out = Command::new("qemu-img").args(["compare", "-f", "raw", "-F", "qcow2"]).arg(raw).arg(img).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("qemu-img compare ({}): {}", out.status, String::from_utf8_lossy(&out.stdout)))
        }
    }
}

pub struct Flaky {
    pub f: std::fs::File,
    pub left: std::rc::Rc<std::cell::Cell<i64>>,
}
impl Flaky {
    fn spend(&self) -> std::io::Result<()> {
        let n = self.left.get();
        if n == 0 {
            return Err(std::io::Error::other("injected failure"));
        }
        if n > 0 {
            self.left.set(n - 1);
        }
        Ok(())
    }
}
impl std::io::Read for Flaky {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.f.read(b)
    }
}
impl std::io::Write for Flaky {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.spend()?;
        self.f.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}
impl std::io::Seek for Flaky {
    fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
        self.f.seek(p)
    }
}
impl romm_core::xbox::qcow2::BackingFile for Flaky {
    fn set_len(&mut self, len: u64) -> std::io::Result<()> {
        self.spend()?;
        self.f.set_len(len)
    }
    fn sync(&mut self) -> std::io::Result<()> {
        self.f.sync_all()
    }
}

#[cfg(target_os = "linux")]
pub struct QemuHolder(std::process::Child);

#[cfg(target_os = "linux")]
impl QemuHolder {
    pub fn start(img: &Path) -> Option<QemuHolder> {
        let child = std::process::Command::new("qemu-io")
            .args(["-c", "sleep 120000"])
            .arg(img)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let h = QemuHolder(child);
        for _ in 0..100 {
            if romm_core::xbox::image_in_use(img).is_some() {
                return Some(h);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("qemu-io never took the image's locks");
    }

    pub fn stop(mut self, img: &Path) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        for _ in 0..100 {
            if romm_core::xbox::image_in_use(img).is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the image stayed locked after qemu-io exited");
    }
}

#[cfg(target_os = "linux")]
impl Drop for QemuHolder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn xex(title_id: u32) -> Vec<u8> {
    let mut b = vec![0u8; 0x100];
    b[0..4].copy_from_slice(b"XEX2");
    b[0x14..0x18].copy_from_slice(&1u32.to_be_bytes()); // optional header count
    b[0x18..0x1C].copy_from_slice(&0x0004_0006u32.to_be_bytes()); // key: execution info
    b[0x1C..0x20].copy_from_slice(&0x40u32.to_be_bytes()); // value: offset from the XEX's start
    b[0x4C..0x50].copy_from_slice(&title_id.to_be_bytes()); // title id sits 0x0C into that block
    b
}

pub fn xbox360_disc(xex: &[u8]) -> Vec<u8> {
    const SECTOR: usize = 2048;
    const MAGIC: &[u8; 20] = b"MICROSOFT*XBOX*MEDIA";
    let (root_sector, file_sector) = (33usize, 34usize);
    let mut img = vec![0u8; file_sector * SECTOR + xex.len()];
    let vd = 0x10000;
    img[vd..vd + 20].copy_from_slice(MAGIC);
    img[vd + 0x14..vd + 0x18].copy_from_slice(&(root_sector as u32).to_le_bytes());
    img[vd + 0x18..vd + 0x1C].copy_from_slice(&(SECTOR as u32).to_le_bytes());
    img[vd + 0x7EC..vd + 0x7EC + 20].copy_from_slice(MAGIC);
    let table = root_sector * SECTOR;
    img[table..table + SECTOR].fill(0xFF);
    let name = b"default.xex";
    let mut e = vec![0u8; 14 + name.len()];
    e[4..8].copy_from_slice(&(file_sector as u32).to_le_bytes());
    e[8..12].copy_from_slice(&(xex.len() as u32).to_le_bytes());
    e[12] = 0x20;
    e[13] = name.len() as u8;
    e[14..].copy_from_slice(name);
    img[table..table + e.len()].copy_from_slice(&e);
    img[file_sector * SECTOR..].copy_from_slice(xex);
    img
}

pub fn op_for(rom_id: i64, action: &str, save_id: impl Into<Option<i64>>, name: &str) -> Value {
    let save_id: Option<i64> = save_id.into();
    json!({"action": action, "rom_id": rom_id, "save_id": save_id, "file_name": name, "slot": "autosave", "emulator": null})
}

pub fn op(action: &str, save_id: Option<i64>, name: &str) -> Value {
    op_for(7, action, save_id, name)
}

pub async fn mock_negotiate(server: &MockServer, ops: Vec<Value>) {
    Mock::given(method("POST"))
        .and(path("/api/sync/negotiate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"session_id": 42, "operations": ops})))
        .mount(server)
        .await;
}
