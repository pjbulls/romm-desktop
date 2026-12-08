pub mod fatx;
pub mod lock;
pub mod qcow2;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use fatx::{DirEntry, Fatx, FatxTime};
use qcow2::Qcow2;

use crate::saves::{is_title_id, read_within_budget, MAX_ARCHIVE_ENTRIES};

pub type XboxResult<T> = std::result::Result<T, XboxError>;

#[derive(Error, Debug)]
pub enum XboxError {
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("qcow2 image: {0}")]
    Qcow2(String),
    #[error("unsupported qcow2 image: {0}")]
    Unsupported(String),
    #[error("Xbox filesystem: {0}")]
    Fatx(String),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

pub trait BlockRead {
    fn size(&self) -> u64;
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> XboxResult<()>;
}

impl<T: BlockRead + ?Sized> BlockRead for &mut T {
    fn size(&self) -> u64 {
        (**self).size()
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> XboxResult<()> {
        (**self).read_at(off, buf)
    }
}

pub trait BlockWrite: BlockRead {
    fn write_at(&mut self, off: u64, data: &[u8]) -> XboxResult<()>;
}

impl<T: BlockWrite + ?Sized> BlockWrite for &mut T {
    fn write_at(&mut self, off: u64, data: &[u8]) -> XboxResult<()> {
        (**self).write_at(off, data)
    }
}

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

pub const DEFAULT_HDD_NAME: &str = "xbox_hdd.qcow2";

pub fn xemu_hdd_path(data_root: &Path) -> PathBuf {
    let configured = std::fs::read_to_string(data_root.join("xemu.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| t.get("sys")?.get("files")?.get("hdd_path")?.as_str().map(str::to_owned))
        .filter(|p| !p.trim().is_empty());
    match configured {
        Some(p) => data_root.join(p),
        None => data_root.join(DEFAULT_HDD_NAME),
    }
}

pub const E_OFFSET: u64 = 0xABE8_0000;
pub const E_SIZE: u64 = 0x1_312D_6000;

pub const MAX_EXPORT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleDir {
    pub save_id: String,
    pub dir_name: String,
}

pub struct XboxHdd<D: BlockRead> {
    fs: Fatx<D>,
}

pub type FileHdd = XboxHdd<Qcow2<BufReader<File>>>;

impl FileHdd {
    pub fn open(path: &Path) -> XboxResult<Self> {
        qcow2::recover_journal(path)?;
        let disk = Qcow2::new(BufReader::new(File::open(path)?))?;
        Self::open_e(disk)
    }

    pub fn open_region(path: &Path, offset: u64, size: u64) -> XboxResult<Self> {
        let disk = Qcow2::new(BufReader::new(File::open(path)?))?;
        Ok(XboxHdd { fs: Fatx::open(disk, offset, size)? })
    }
}

impl<D: BlockRead> XboxHdd<D> {
    pub fn open_e(mut disk: D) -> XboxResult<Self> {
        let rest = disk.size().saturating_sub(E_OFFSET) & !511;
        let mut fallback = None;
        let mut last_err = None;
        for size in [E_SIZE, rest] {
            let root = Fatx::open(&mut disk, E_OFFSET, size).and_then(|mut fs| {
                let root = fs.root_cluster();
                fs.read_dir(root)
            });
            match root {
                Ok(es) if es.iter().any(|e| e.name.eq_ignore_ascii_case("UDATA") || e.name.eq_ignore_ascii_case("TDATA")) => {
                    return Ok(XboxHdd { fs: Fatx::open(disk, E_OFFSET, size)? });
                }
                Ok(_) => {
                    fallback.get_or_insert(size);
                }
                Err(e) => last_err = Some(e),
            }
        }
        if let Some(size) = fallback {
            return Ok(XboxHdd { fs: Fatx::open(disk, E_OFFSET, size)? });
        }
        Err(last_err.unwrap_or_else(|| XboxError::Fatx("no usable E: partition".into())))
    }

    pub fn with_region(disk: D, offset: u64, size: u64) -> XboxResult<Self> {
        Ok(XboxHdd { fs: Fatx::open(disk, offset, size)? })
    }

    pub fn fatx(&mut self) -> &mut Fatx<D> {
        &mut self.fs
    }

    pub fn device(&self) -> &D {
        self.fs.device()
    }

    pub fn device_mut(&mut self) -> &mut D {
        self.fs.device_mut()
    }

    pub fn into_device(self) -> D {
        self.fs.into_device()
    }

    fn udata(&mut self) -> XboxResult<Option<DirEntry>> {
        let root = self.fs.root_cluster();
        Ok(self.fs.find(root, "UDATA")?.filter(DirEntry::is_dir))
    }

    pub fn titles(&mut self) -> XboxResult<Vec<TitleDir>> {
        let Some(udata) = self.udata()? else { return Ok(Vec::new()) };
        Ok(self
            .fs
            .read_dir(udata.first_cluster)?
            .into_iter()
            .filter(|e| e.is_dir() && is_title_id(&e.name))
            .map(|e| TitleDir { save_id: e.name.to_ascii_uppercase(), dir_name: e.name })
            .collect())
    }

    pub fn export_zip(&mut self, save_id: &str) -> XboxResult<Option<Vec<u8>>> {
        Ok(self.export_save(save_id)?.map(|s| s.zip))
    }

    pub fn export_save(&mut self, save_id: &str) -> XboxResult<Option<SaveExport>> {
        if !is_title_id(save_id) {
            return Err(XboxError::Fatx(format!("{save_id:?} is not an 8-digit title id")));
        }
        let root_name = save_id.to_ascii_uppercase();
        let Some(udata) = self.udata()? else { return Ok(None) };
        let Some(dir) = self.fs.find(udata.first_cluster, save_id)?.filter(DirEntry::is_dir) else { return Ok(None) };

        let mut nodes = Vec::new();
        let mut budget = MAX_EXPORT_BYTES;
        let mut seen = HashSet::from([dir.first_cluster]);
        self.collect(dir.first_cluster, &root_name, 0, &mut seen, &mut nodes, &mut budget)?;
        if !nodes.iter().any(|n| matches!(n, Node::File(..))) {
            return Ok(None);
        }

        let now = SystemTime::now();
        let modified = nodes
            .iter()
            .filter_map(|n| match n {
                Node::File(_, _, t) => t.to_system_time(),
                Node::Dir(..) => None,
            })
            .max()
            .map(|t| t.min(now));

        let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
        for node in nodes {
            match node {
                Node::Dir(path, t) => zw.add_directory(path, zip_options(t))?,
                Node::File(path, data, t) => {
                    zw.start_file(path, zip_options(t))?;
                    zw.write_all(&data)?;
                }
            }
        }
        Ok(Some(SaveExport { zip: zw.finish()?.into_inner(), modified }))
    }

    fn collect(
        &mut self,
        dir_first: u32,
        prefix: &str,
        depth: usize,
        seen: &mut HashSet<u32>,
        out: &mut Vec<Node>,
        budget: &mut u64,
    ) -> XboxResult<()> {
        if depth > MAX_DEPTH {
            return Err(XboxError::Fatx("folders nested too deeply".into()));
        }
        let mut entries = self.fs.read_dir(dir_first)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for e in entries {
            if e.name.is_empty() || e.name == "." || e.name == ".." || e.name.contains(['/', '\\', '\0']) {
                return Err(XboxError::Fatx(format!("unsafe file name {:?}", e.name)));
            }
            let path = format!("{prefix}/{}", e.name);
            if e.is_dir() {
                if !seen.insert(e.first_cluster) {
                    return Err(XboxError::Fatx("folder structure loops back on itself".into()));
                }
                out.push(Node::Dir(path.clone(), e.modified));
                self.collect(e.first_cluster, &path, depth + 1, seen, out, budget)?;
            } else {
                *budget = budget
                    .checked_sub(e.size as u64)
                    .ok_or_else(|| XboxError::Fatx(format!("save is larger than {} MiB", MAX_EXPORT_BYTES >> 20)))?;
                let data = self.fs.read_file(&e)?;
                out.push(Node::File(path, data, e.modified));
            }
        }
        Ok(())
    }
}

pub struct SaveExport {
    pub zip: Vec<u8>,
    pub modified: Option<SystemTime>,
}

fn zip_options(t: FatxTime) -> SimpleFileOptions {
    let base = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let dt = t.parts().and_then(|(y, mo, d, h, mi, s)| {
        zip::DateTime::from_date_and_time(u16::try_from(y).ok()?, mo as u8, d as u8, h as u8, mi as u8, s as u8).ok()
    });
    match dt {
        Some(dt) => base.last_modified_time(dt),
        None => base,
    }
}

fn fatx_time_from_zip(dt: Option<zip::DateTime>) -> Option<FatxTime> {
    let dt = dt?;
    if !(2001..=2127).contains(&dt.year()) {
        return None;
    }
    Some(FatxTime::new(dt.year() as i32, dt.month() as u32, dt.day() as u32, dt.hour() as u32, dt.minute() as u32, dt.second() as u32))
}

enum Node {
    Dir(String, FatxTime),
    File(String, Vec<u8>, FatxTime),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportSummary {
    pub files: usize,
    pub dirs: usize,
    pub bytes: u64,
}

struct SaveNode {
    rel: String,
    data: Option<Vec<u8>>,
    modified: Option<FatxTime>,
}

fn parse_save_zip(save_id: &str, bytes: &[u8]) -> XboxResult<Vec<SaveNode>> {
    parse_save_zip_within(save_id, bytes, MAX_ARCHIVE_ENTRIES, MAX_EXPORT_BYTES)
}

fn parse_save_zip_within(save_id: &str, bytes: &[u8], max_entries: usize, max_bytes: u64) -> XboxResult<Vec<SaveNode>> {
    let bad = |m: String| XboxError::Fatx(format!("the save zip can't be restored: {m}"));
    let mut z = ZipArchive::new(Cursor::new(bytes))?;
    if z.len() > max_entries {
        return Err(bad(format!("it has {} entries", z.len())));
    }
    let mut nodes: BTreeMap<String, SaveNode> = BTreeMap::new();
    let mut budget = max_bytes;
    for i in 0..z.len() {
        let mut f = z.by_index(i)?;
        let raw = f.name().map_err(|e| bad(format!("entry {i} has a name that can't be read ({e})")))?.into_owned();
        if raw.contains('\\') || raw.starts_with('/') || raw.contains('\0') {
            return Err(bad(format!("entry {raw:?} has an unsafe path")));
        }
        let is_dir = f.is_dir() || raw.ends_with('/');
        let comps: Vec<&str> = raw.trim_end_matches('/').split('/').collect();
        if !comps[0].eq_ignore_ascii_case(save_id) {
            return Err(bad(format!("entry {raw:?} is not inside the folder {}", save_id.to_ascii_uppercase())));
        }
        if comps.len() == 1 {
            if !is_dir {
                return Err(bad(format!("{raw:?} is a file where the title folder should be")));
            }
            continue;
        }
        let rel_comps = &comps[1..];
        if rel_comps.len() > MAX_DEPTH {
            return Err(bad(format!("{raw:?} is nested too deeply")));
        }
        for c in rel_comps {
            fatx::check_name(c).map_err(|e| bad(e.to_string()))?;
        }
        let key = |n: usize| rel_comps[..n].join("/").to_ascii_lowercase();
        for n in 1..rel_comps.len() {
            match nodes.get(&key(n)) {
                Some(SaveNode { data: Some(_), .. }) => return Err(bad(format!("{raw:?} is inside a file"))),
                Some(_) => {}
                None => {
                    nodes.insert(key(n), SaveNode { rel: rel_comps[..n].join("/"), data: None, modified: None });
                }
            }
        }
        let k = key(rel_comps.len());
        if is_dir {
            match nodes.get(&k) {
                Some(SaveNode { data: Some(_), .. }) => return Err(bad(format!("{raw:?} is both a file and a folder"))),
                Some(_) => {}
                None => {
                    nodes.insert(k, SaveNode { rel: rel_comps.join("/"), data: None, modified: fatx_time_from_zip(f.last_modified()) });
                }
            }
        } else {
            if nodes.contains_key(&k) {
                return Err(bad(format!("{raw:?} appears twice (names are not case-sensitive)")));
            }
            let too_big = || bad(format!("it is larger than {} MiB", max_bytes >> 20));
            let size = f.size();
            if size > u32::MAX as u64 {
                return Err(too_big());
            }
            let data = read_within_budget(&mut f, size, &mut budget)?.ok_or_else(too_big)?;
            nodes.insert(k, SaveNode { rel: rel_comps.join("/"), data: Some(data), modified: fatx_time_from_zip(f.last_modified()) });
        }
    }
    if !nodes.values().any(|n| n.data.is_some()) {
        return Err(bad("it holds no files".into()));
    }
    Ok(nodes.into_values().collect())
}

impl<D: BlockRead + BlockWrite> XboxHdd<D> {
    pub fn import_zip(&mut self, save_id: &str, zip: &[u8]) -> XboxResult<ImportSummary> {
        if !is_title_id(save_id) {
            return Err(XboxError::Fatx(format!("{save_id:?} is not an 8-digit title id")));
        }
        let nodes = parse_save_zip(save_id, zip)?;
        let bpc = self.fs.bytes_per_cluster();
        let per_dir = bpc / 64;

        let udata_existing = self.udata()?;
        let existing = match &udata_existing {
            Some(u) => self.fs.find(u.first_cluster, save_id)?,
            None => None,
        };
        let freed = match &existing {
            Some(e) => self.fs.clusters_used(e)?,
            None => 0,
        };
        let mut children: HashMap<String, u64> = HashMap::new();
        let mut need = 2u64; // the title folder and UDATA, if it must be made
        for n in &nodes {
            let parent = n.rel.rsplit_once('/').map_or("", |(p, _)| p).to_ascii_lowercase();
            *children.entry(parent).or_default() += 1;
            need += match &n.data {
                None => 1,
                Some(d) => (d.len() as u64).div_ceil(bpc).max(1),
            };
        }
        need += children.values().map(|&c| c.div_ceil(per_dir).saturating_sub(1)).sum::<u64>();
        self.fs.begin_write()?;
        let free = self.fs.free_clusters()? + freed;
        if free < need {
            return Err(XboxError::Fatx(format!(
                "not enough free space on the Xbox hard disk: the save needs {} KiB and {} KiB is free",
                need * bpc / 1024,
                free * bpc / 1024
            )));
        }

        let ts = FatxTime::now();
        let root = self.fs.root_cluster();
        let udata = match udata_existing {
            Some(u) => u.first_cluster,
            None => self.fs.create_dir(root, "UDATA", ts)?,
        };
        let dir_name = match &existing {
            Some(e) => e.name.clone(),
            None => save_id.to_ascii_lowercase(),
        };
        if existing.is_some() {
            self.fs.remove(udata, &dir_name)?;
        }
        let title = self.fs.create_dir(udata, &dir_name, ts)?;

        let mut dirs: HashMap<String, u32> = HashMap::from([(String::new(), title)]);
        let (mut files, mut folders, mut bytes) = (0, 0, 0u64);
        for n in &nodes {
            let (parent, name) = n.rel.rsplit_once('/').unwrap_or(("", &n.rel));
            let parent_first = dirs[&parent.to_ascii_lowercase()];
            match &n.data {
                None => {
                    let c = self.fs.create_dir(parent_first, name, n.modified.unwrap_or(ts))?;
                    dirs.insert(n.rel.to_ascii_lowercase(), c);
                    folders += 1;
                }
                Some(d) => {
                    self.fs.create_file(parent_first, name, d, n.modified.unwrap_or(ts))?;
                    files += 1;
                    bytes += d.len() as u64;
                }
            }
        }
        self.fs.flush_fat()?;

        let root_name = save_id.to_ascii_uppercase();
        let mut got = Vec::new();
        let mut budget = MAX_EXPORT_BYTES;
        self.collect(title, &root_name, 0, &mut HashSet::from([title]), &mut got, &mut budget)?;
        let got: HashMap<String, Option<Vec<u8>>> = got
            .into_iter()
            .map(|n| match n {
                Node::Dir(p, _) => (p, None),
                Node::File(p, d, _) => (p, Some(d)),
            })
            .collect();
        let want: HashMap<String, Option<Vec<u8>>> =
            nodes.into_iter().map(|n| (format!("{root_name}/{}", n.rel), n.data)).collect();
        if got != want {
            return Err(XboxError::Fatx("what was written does not read back as the save it was given".into()));
        }
        Ok(ImportSummary { files, dirs: folders, bytes })
    }
}

pub fn image_in_use(image: &Path) -> Option<String> {
    lock::in_use(image)
}

pub fn check_writable(image: &Path) -> XboxResult<()> {
    if let Some(why) = lock::in_use(image) {
        return Err(XboxError::Fatx(format!("the disk image is in use: {why}")));
    }
    let hdd = FileHdd::open(image)?;
    match hdd.device().write_blocker() {
        Some(why) => Err(XboxError::Fatx(format!("the disk image {why}"))),
        None => Ok(()),
    }
}

pub fn zip_title_id(zip: &[u8]) -> Option<String> {
    let mut z = ZipArchive::new(Cursor::new(zip)).ok()?;
    let name = z.by_index(0).ok()?.name().ok()?.into_owned();
    let root = name.split('/').next()?;
    is_title_id(root).then(|| root.to_ascii_uppercase())
}

pub fn import_save(image: &Path, save_id: &str, zip: &[u8]) -> XboxResult<ImportSummary> {
    qcow2::recover_journal(image)?;
    let file = lock::open_exclusive(image)?;
    let mut hdd = XboxHdd::open_e(Qcow2::new(file)?)?;
    hdd.device_mut().begin(Some(&qcow2::journal_path(image)))?;
    match hdd.import_zip(save_id, zip) {
        Ok(summary) => {
            hdd.device_mut().commit()?;
            Ok(summary)
        }
        Err(e) => match hdd.device_mut().rollback() {
            Ok(()) => Err(e),
            Err(r) => Err(XboxError::Fatx(format!(
                "{e}; and undoing it failed too ({r}). The image will be put back the next time it is opened"
            ))),
        },
    }
}

#[cfg(test)]
mod zip_limit_tests {
    use super::*;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            w.start_file(*name, SimpleFileOptions::default()).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn refusal(r: XboxResult<Vec<SaveNode>>) -> String {
        match r {
            Ok(_) => panic!("expected the zip to be refused"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn a_zip_with_too_many_entries_is_refused() {
        let z = zip_of(&[("4D5307E6/a", b"1"), ("4D5307E6/b", b"2"), ("4D5307E6/c", b"3")]);
        assert!(refusal(parse_save_zip_within("4D5307E6", &z, 2, 1 << 20)).contains("it has 3 entries"));
        assert_eq!(parse_save_zip_within("4D5307E6", &z, 3, 1 << 20).unwrap().len(), 3);
    }

    #[test]
    fn a_zip_that_unpacks_to_too_much_is_refused_across_its_files() {
        let big = vec![7u8; 600];
        let z = zip_of(&[("4D5307E6/a", &big), ("4D5307E6/b", &big)]);
        assert!(refusal(parse_save_zip_within("4D5307E6", &z, 100, 1000)).contains("it is larger than"));
        assert_eq!(parse_save_zip_within("4D5307E6", &z, 100, 1200).unwrap().len(), 2, "exactly the budget is allowed");
    }

    #[test]
    fn the_real_limits_are_the_ones_the_save_zip_is_held_to() {
        let z = zip_of(&[("4D5307E6/SaveData.dat", b"data")]);
        assert_eq!(parse_save_zip("4D5307E6", &z).unwrap().len(), 1);
        assert_eq!(MAX_ARCHIVE_ENTRIES, 20_000);
        assert_eq!(MAX_EXPORT_BYTES, 256 * 1024 * 1024);
    }
}
