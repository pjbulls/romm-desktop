use std::collections::BTreeMap;
use std::path::{Path, PathBuf};


use crate::paths::{Os, PathCtx};

const ARCADE_CORES: &[&str] = &["fbneo", "mame2003_plus", "mame"];

pub const CORES: &[(&str, &[&str])] = &[
    ("nes", &["fceumm", "nestopia", "mesen", "quicknes"]),
    ("snes", &["snes9x", "bsnes"]),
    ("sfam", &["snes9x", "bsnes"]),
    ("n64", &["mupen64plus_next", "parallel_n64"]),
    ("gb", &["gambatte", "mgba", "sameboy", "gearboy", "tgbdual", "vbam"]),
    ("gbc", &["gambatte", "mgba", "sameboy", "gearboy", "tgbdual", "vbam"]),
    ("gba", &["mgba", "vbam", "gpsp"]),
    ("nds", &["melonds", "melondsds", "desmume"]),
    ("genesis", &["genesis_plus_gx", "picodrive"]),
    ("sms", &["genesis_plus_gx", "picodrive", "gearsystem"]),
    ("gamegear", &["genesis_plus_gx", "gearsystem"]),
    ("segacd", &["genesis_plus_gx", "picodrive"]),
    ("dc", &["flycast"]),
    ("atari2600", &["stella"]),
    ("atari7800", &["prosystem"]),
    ("lynx", &["handy"]),
    ("tg16", &["mednafen_pce_fast", "mednafen_pce"]),
    ("virtualboy", &["mednafen_vb"]),
    ("wonderswan", &["mednafen_wswan"]),
    ("wonderswan-color", &["mednafen_wswan"]),
    ("neo-geo-pocket", &["mednafen_ngp"]),
    ("neo-geo-pocket-color", &["mednafen_ngp"]),
    ("neogeoaes", &["fbneo", "geolith"]),
    ("arcade", ARCADE_CORES),
    ("mame", &["mame2003_plus", "mame"]),
    ("fbneo", &["fbneo"]),
    ("fba", &["fbneo"]),
    ("cps1", ARCADE_CORES),
    ("cps2", ARCADE_CORES),
    ("cps3", ARCADE_CORES),
    ("model1", ARCADE_CORES),
    ("system16", ARCADE_CORES),
    ("system32", ARCADE_CORES),
    ("system-32", ARCADE_CORES),
    ("psx", &["pcsx_rearmed", "swanstation", "mednafen_psx"]),
];

const CORE_LABELS: &[(&str, &str)] = &[
    ("fceumm", "FCEUmm"),
    ("nestopia", "Nestopia"),
    ("mesen", "Mesen"),
    ("quicknes", "QuickNES"),
    ("snes9x", "Snes9x"),
    ("bsnes", "bsnes"),
    ("mupen64plus_next", "Mupen64Plus-Next"),
    ("parallel_n64", "ParaLLEl N64"),
    ("gambatte", "Gambatte"),
    ("mgba", "mGBA"),
    ("sameboy", "SameBoy"),
    ("gearboy", "Gearboy"),
    ("tgbdual", "TGB Dual"),
    ("vbam", "VBA-M"),
    ("gpsp", "gpSP"),
    ("melonds", "melonDS"),
    ("melondsds", "melonDS DS"),
    ("desmume", "DeSmuME"),
    ("genesis_plus_gx", "Genesis Plus GX"),
    ("picodrive", "PicoDrive"),
    ("gearsystem", "Gearsystem"),
    ("flycast", "Flycast"),
    ("stella", "Stella"),
    ("prosystem", "ProSystem"),
    ("handy", "Handy"),
    ("mednafen_pce_fast", "Beetle PCE Fast"),
    ("mednafen_pce", "Beetle PCE"),
    ("mednafen_vb", "Beetle VB"),
    ("mednafen_wswan", "Beetle WonderSwan"),
    ("mednafen_ngp", "Beetle NeoPop"),
    ("geolith", "Geolith"),
    ("fbneo", "FinalBurn Neo"),
    ("mame2003_plus", "MAME 2003-Plus"),
    ("mame", "MAME"),
    ("pcsx_rearmed", "PCSX-ReARMed"),
    ("swanstation", "SwanStation"),
    ("mednafen_psx", "Beetle PSX"),
];

pub fn cores_for(slug: &str) -> &'static [&'static str] {
    CORES.iter().find(|(s, _)| *s == slug).map(|(_, c)| *c).unwrap_or(&[])
}

pub fn core_slug(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let base = base.rsplit_once('.').filter(|(_, ext)| matches!(*ext, "so" | "dll" | "dylib")).map_or(base, |(b, _)| b);
    base.strip_suffix("_libretro").unwrap_or(base).to_string()
}

pub fn default_core(slug: &str) -> Option<&'static str> {
    cores_for(slug).first().copied()
}

pub fn supported_slugs() -> impl Iterator<Item = &'static str> {
    CORES.iter().map(|(s, _)| *s)
}

pub fn core_label(core: &str) -> String {
    CORE_LABELS.iter().find(|(c, _)| *c == core).map(|(_, l)| l.to_string()).unwrap_or_else(|| core.to_string())
}

pub fn parse_cfg(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            let v = v.trim().trim_matches('"').to_string();
            Some((k.trim().to_string(), v))
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
    pub saves: PathBuf,
    pub states: PathBuf,
    pub system: PathBuf,
    pub core_dirs: Vec<PathBuf>,
    pub info_dirs: Vec<PathBuf>,
    /// `None` when `retroarch.cfg` doesn't say.
    pub sort_saves_by_core: Option<bool>,
    pub sort_saves_by_content: bool,
    /// `None` when `retroarch.cfg` doesn't say.
    pub sort_states_by_core: Option<bool>,
    pub sort_states_by_content: bool,
    pub config_dir: PathBuf,
    pub global_options: PathBuf,
    pub global_core_options: bool,
}

fn resolve_dir(value: Option<&String>, root: &Path, default_sub: &str, ctx: &PathCtx) -> PathBuf {
    let v = value.map(|s| s.trim()).unwrap_or("");
    if v.is_empty() || v == "default" {
        return root.join(default_sub);
    }
    if let Some(rest) = v.strip_prefix(':') {
        return root.join(rest.trim_start_matches(['/', '\\']));
    }
    if let Some(rest) = v.strip_prefix('~') {
        if let Some(home) = &ctx.home {
            return home.join(rest.trim_start_matches(['/', '\\']));
        }
    }
    PathBuf::from(v)
}

pub fn layout(root: &Path, os: Os, ctx: &PathCtx) -> Layout {
    let cfg = std::fs::read_to_string(root.join("retroarch.cfg")).map(|t| parse_cfg(&t)).unwrap_or_default();
    let flag = |k: &str| cfg.get(k).is_some_and(|v| v == "true");

    let mut core_dirs = vec![resolve_dir(cfg.get("libretro_directory"), root, "cores", ctx)];
    if os == Os::Linux {
        core_dirs.push(PathBuf::from("/usr/lib/libretro"));
        core_dirs.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libretro"));
    }

    let mut info_dirs = vec![resolve_dir(cfg.get("libretro_info_path"), root, "info", ctx)];
    if os == Os::Linux {
        info_dirs.push(PathBuf::from("/usr/share/libretro/info"));
    }

    Layout {
        root: root.to_path_buf(),
        saves: resolve_dir(cfg.get("savefile_directory"), root, "saves", ctx),
        states: resolve_dir(cfg.get("savestate_directory"), root, "states", ctx),
        system: resolve_dir(cfg.get("system_directory"), root, "system", ctx),
        core_dirs,
        info_dirs,
        sort_saves_by_core: cfg.get("sort_savefiles_enable").map(|v| v == "true"),
        sort_saves_by_content: flag("sort_savefiles_by_content_enable"),
        sort_states_by_core: cfg.get("sort_savestates_enable").map(|v| v == "true"),
        sort_states_by_content: flag("sort_savestates_by_content_enable"),
        config_dir: resolve_dir(cfg.get("rgui_config_directory"), root, "config", ctx),
        global_options: match cfg.get("core_options_path").map(|v| v.trim()).filter(|v| !v.is_empty()) {
            Some(_) => resolve_dir(cfg.get("core_options_path"), root, "retroarch-core-options.cfg", ctx),
            None => root.join("retroarch-core-options.cfg"),
        },
        global_core_options: flag("global_core_options"),
    }
}

pub fn find_core(layout: &Layout, core: &str, os: Os) -> Option<PathBuf> {
    let file = match os {
        Os::Linux => format!("{core}_libretro.so"),
        Os::Windows => format!("{core}_libretro.dll"),
    };
    layout.core_dirs.iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

/// The first `<stem>.<ext>` in `dir`, in the order of `extensions`.
pub fn find_save(dir: &Path, stem: &str, extensions: &[String]) -> Option<PathBuf> {
    extensions.iter().map(|ext| dir.join(format!("{stem}.{ext}"))).find(|p| p.is_file())
}

pub fn core_dir_name(layout: &Layout, core: &str) -> String {
    for dir in &layout.info_dirs {
        let Ok(text) = std::fs::read_to_string(dir.join(format!("{core}_libretro.info"))) else { continue };
        if let Some(name) = parse_cfg(&text).get("corename").filter(|n| !n.is_empty()) {
            return name.clone();
        }
    }
    core_label(core)
}

/// The folder RetroArch keeps `core`'s saves for `content` in. A save of the same name anywhere else may be another
/// system's game, or another core's, so it is not looked for (nor does Argosy).
pub fn save_dir(layout: &Layout, core: &str, content: &Path) -> PathBuf {
    sorted_dir(layout, &layout.saves, layout.sort_saves_by_core, layout.sort_saves_by_content, core, content)
}

/// [`save_dir`], for save states.
pub fn state_dir(layout: &Layout, core: &str, content: &Path) -> PathBuf {
    sorted_dir(layout, &layout.states, layout.sort_states_by_core, layout.sort_states_by_content, core, content)
}

/// The content's folder, then the core's, under `base`, as far as the config sorts: the order of RetroArch's
/// `runloop_path_set_redirect`.
fn sorted_dir(layout: &Layout, base: &Path, by_core: Option<bool>, by_content: bool, core: &str, content: &Path) -> PathBuf {
    let mut dir = base.to_path_buf();
    if by_content {
        if let Some(name) = content.parent().and_then(|p| p.file_name()) {
            dir.push(name);
        }
    }
    if by_core == Some(false) || core.is_empty() {
        return dir;
    }
    let name = core_dir_name(layout, core);
    match existing_folder(&dir, &name) {
        Some(made) => made,
        None if by_core == Some(true) => dir.join(name),
        // The config doesn't say: a core folder is used only if there is one, as Argosy does.
        None => dir,
    }
}

/// A folder in `parent` called `name` but for case, spaces, hyphens and underscores (Argosy's matching), the exact
/// one first.
fn existing_folder(parent: &Path, name: &str) -> Option<PathBuf> {
    let exact = parent.join(name);
    if exact.is_dir() {
        return Some(exact);
    }
    let key = |s: &str| s.chars().filter(|c| !matches!(c, ' ' | '-' | '_')).flat_map(char::to_lowercase).collect::<String>();
    let want = key(name);
    std::fs::read_dir(parent)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_str().is_some_and(|n| key(n) == want) && e.path().is_dir())
        .map(|e| e.path())
        .min()
}

pub fn core_options(layout: &Layout, core: &str) -> Vec<(String, String)> {
    let name = core_dir_name(layout, core);
    let mut files = vec![layout.config_dir.join(&name).join(format!("{name}.opt"))];
    files.push(layout.global_options.clone());
    let prefixes = [format!("{core}_"), if core == "flycast" { "reicast_".to_string() } else { String::new() }];
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for (k, v) in parse_cfg(&text) {
            if prefixes.iter().any(|p| !p.is_empty() && k.starts_with(p.as_str())) {
                found.entry(k).or_insert(v); // the per-core file, read first, wins
            }
        }
    }
    found.into_iter().collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionsTarget {
    pub path: PathBuf,
    pub seed: Option<PathBuf>,
}

pub fn options_target(layout: &Layout, core: &str) -> OptionsTarget {
    if layout.global_core_options {
        return OptionsTarget { path: layout.global_options.clone(), seed: None };
    }
    let name = core_dir_name(layout, core);
    let path = layout.config_dir.join(&name).join(format!("{name}.opt"));
    let seed = (!path.exists()).then(|| layout.global_options.clone());
    OptionsTarget { path, seed }
}

pub fn overriding_option_files(layout: &Layout, core: &str) -> usize {
    let name = core_dir_name(layout, core);
    let own = format!("{name}.opt");
    std::fs::read_dir(layout.config_dir.join(&name))
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| {
                    let n = e.file_name();
                    let n = n.to_string_lossy();
                    n.ends_with(".opt") && n != own.as_str()
                })
                .count()
        })
        .unwrap_or(0)
}

pub fn is_state_name(file_name: &str, stem: &str) -> bool {
    let Some(rest) = file_name.strip_prefix(stem).and_then(|r| r.strip_prefix(".state")) else {
        return false;
    };
    rest.is_empty() || rest == ".auto" || rest.chars().all(|c| c.is_ascii_digit())
}

/// `stem`'s save states in `dir` (see [`state_dir`]), by name.
pub fn find_state_files(dir: &Path, stem: &str) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut found: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .filter(|(name, _)| is_state_name(name, stem))
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cfg_and_resolves_relative_dirs() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(
            t.path().join("retroarch.cfg"),
            "savefile_directory = \":\\mysaves\"\nsystem_directory = \"default\"\nsort_savefiles_enable = \"true\"\nlibretro_directory = \"/opt/cores\"\n",
        )
        .unwrap();
        let l = layout(t.path(), Os::Windows, &PathCtx::default());
        assert_eq!(l.saves, t.path().join("mysaves"));
        assert_eq!(l.system, t.path().join("system"));
        assert_eq!(l.states, t.path().join("states"));
        assert!(l.sort_saves_by_core == Some(true) && !l.sort_saves_by_content);
        assert_eq!(l.core_dirs[0], PathBuf::from("/opt/cores"));
    }

    #[test]
    fn missing_cfg_uses_defaults() {
        let t = tempfile::tempdir().unwrap();
        let l = layout(t.path(), Os::Linux, &PathCtx::default());
        assert_eq!(l.saves, t.path().join("saves"));
        assert!(l.core_dirs.contains(&PathBuf::from("/usr/lib/libretro")));
    }

    fn put(root: &Path, file: &str, text: &str) {
        let p = root.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn srm() -> Vec<String> {
        vec!["srm".to_string(), "sav".to_string()]
    }

    #[test]
    fn finds_an_installed_core() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "cores/snes9x_libretro.dll", "");
        let l = layout(t.path(), Os::Windows, &PathCtx::default());
        assert!(find_core(&l, "snes9x", Os::Windows).is_some());
        assert!(find_core(&l, "mgba", Os::Windows).is_none());
    }

    #[test]
    fn a_game_of_the_same_name_in_another_cores_folder_is_not_this_games_save() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "retroarch.cfg", "sort_savefiles_enable = \"true\"\n");
        put(t.path(), "saves/Genesis Plus GX/Zelda.srm", "genesis");
        put(t.path(), "saves/Zelda.srm", "left from before sorting was on");
        let l = layout(t.path(), Os::Linux, &PathCtx::default());
        let dir = save_dir(&l, "snes9x", Path::new("/roms/snes/Zelda.sfc"));
        assert_eq!(dir, t.path().join("saves/Snes9x"));
        assert!(find_save(&dir, "Zelda", &srm()).is_none());
    }

    #[test]
    fn a_config_that_doesnt_say_uses_the_cores_folder_only_if_there_is_one() {
        let t = tempfile::tempdir().unwrap();
        let l = layout(t.path(), Os::Linux, &PathCtx::default());
        let content = Path::new("/roms/snes/Zelda.sfc");
        put(t.path(), "saves/Genesis Plus GX/Zelda.srm", "genesis");
        assert_eq!(save_dir(&l, "snes9x", content), t.path().join("saves"));
        std::fs::create_dir_all(t.path().join("saves/Snes9x")).unwrap();
        assert_eq!(save_dir(&l, "snes9x", content), t.path().join("saves/Snes9x"));
    }

    #[test]
    fn a_core_folder_is_matched_whatever_its_case_and_separators() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "retroarch.cfg", "sort_savefiles_enable = \"true\"\n");
        std::fs::create_dir_all(t.path().join("saves/genesis_plus_gx")).unwrap();
        let l = layout(t.path(), Os::Linux, &PathCtx::default());
        assert_eq!(save_dir(&l, "genesis_plus_gx", Path::new("/r/g.md")), t.path().join("saves/genesis_plus_gx"));
    }

    #[test]
    fn recognises_state_names_but_not_thumbnails_or_other_games() {
        for ok in ["Zelda.state", "Zelda.state1", "Zelda.state12", "Zelda.state.auto"] {
            assert!(is_state_name(ok, "Zelda"), "{ok}");
        }
        for no in ["Zelda.state1.png", "Zelda.srm", "Zelda 2.state", "Zeldax.state", "Zelda.states", "Zelda.state.bak"] {
            assert!(!is_state_name(no, "Zelda"), "{no}");
        }
    }

    #[test]
    fn state_files_are_those_of_the_one_folder() {
        let t = tempfile::tempdir().unwrap();
        for f in ["states/Zelda.state1", "states/Zelda.state1.png", "states/Other.state1", "states/Snes9x/Zelda.state2"] {
            put(t.path(), f, "x");
        }
        let names: Vec<_> = find_state_files(&t.path().join("states"), "Zelda").into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["Zelda.state1"]);
    }

    #[test]
    fn core_table() {
        assert_eq!(default_core("snes"), Some("snes9x"));
        assert_eq!(default_core("ps2"), None);
        assert!(cores_for("ps2").is_empty());
    }

    #[test]
    fn defaults_are_unchanged_by_the_multi_core_table() {
        for (slug, core) in [
            ("nes", "fceumm"), ("snes", "snes9x"), ("sfam", "snes9x"), ("n64", "mupen64plus_next"),
            ("gb", "gambatte"), ("gbc", "gambatte"), ("gba", "mgba"), ("nds", "melonds"),
            ("genesis", "genesis_plus_gx"), ("sms", "genesis_plus_gx"), ("gamegear", "genesis_plus_gx"),
            ("segacd", "genesis_plus_gx"), ("dc", "flycast"), ("atari2600", "stella"),
            ("atari7800", "prosystem"), ("lynx", "handy"), ("tg16", "mednafen_pce_fast"),
            ("virtualboy", "mednafen_vb"), ("wonderswan", "mednafen_wswan"),
            ("wonderswan-color", "mednafen_wswan"), ("neo-geo-pocket", "mednafen_ngp"),
            ("neo-geo-pocket-color", "mednafen_ngp"), ("neogeoaes", "fbneo"), ("arcade", "fbneo"),
            ("psx", "pcsx_rearmed"),
        ] {
            assert_eq!(default_core(slug), Some(core), "{slug}");
        }
        assert_eq!(supported_slugs().count(), 35);
    }

    #[test]
    fn neo_geo_aes_is_played_by_the_cores_that_can_load_what_romm_holds_for_it() {
        assert_eq!(cores_for("neogeoaes"), ["fbneo", "geolith"]);
        assert!(cores_for("neo-geo-aes").is_empty(), "that is not a slug RomM sends");
        assert_eq!(default_core("neogeoaes"), Some("fbneo"));
        assert_eq!(core_label("geolith"), "Geolith");
        assert_eq!(cores_for("neo-geo-pocket"), ["mednafen_ngp"]);
    }

    #[test]
    fn arcade_platforms_romm_sends_are_playable_or_left_out_on_purpose() {
        const SET_PLATFORMS: &[&str] = &["arcade", "mame", "mame-advmame", "fbneo", "fba"];
        const RETIRED_INTO_ARCADE: &[&str] = &["cps1", "cps2", "cps3", "model1", "system16", "system32", "system-32"];
        const NO_CORE: &[&str] = &["mame-advmame"];

        for slug in SET_PLATFORMS.iter().chain(RETIRED_INTO_ARCADE) {
            assert_eq!(cores_for(slug).is_empty(), NO_CORE.contains(slug), "{slug}: {:?}", cores_for(slug));
        }
        for slug in RETIRED_INTO_ARCADE {
            assert_eq!(cores_for(slug), cores_for("arcade"), "{slug} is what 5.5 turns into `arcade`, so it plays like it");
        }
        assert_eq!(default_core("arcade"), Some("fbneo"));
        assert_eq!(default_core("mame"), Some("mame2003_plus"));
        assert_eq!(default_core("fbneo"), Some("fbneo"));
        assert_eq!(default_core("fba"), Some("fbneo"));
    }

    #[test]
    fn core_table_is_well_formed() {
        let mut seen = std::collections::BTreeSet::new();
        for (slug, cores) in CORES {
            assert!(seen.insert(*slug), "duplicate platform {slug}");
            assert!(!cores.is_empty(), "{slug} has no cores");
            let unique: std::collections::BTreeSet<_> = cores.iter().collect();
            assert_eq!(unique.len(), cores.len(), "{slug} lists a core twice");
            for c in *cores {
                assert!(!c.contains("_libretro") && !c.contains('/') && !c.contains(' '), "{c} should be a bare core name");
            }
        }
        for (_, cores) in CORES {
            for c in *cores {
                assert!(CORE_LABELS.iter().any(|(id, _)| id == c), "{c} has no entry in CORE_LABELS");
            }
        }
        let offered: std::collections::BTreeSet<&str> = CORES.iter().flat_map(|(_, c)| c.iter().copied()).collect();
        for (id, _) in CORE_LABELS {
            assert!(offered.contains(id), "CORE_LABELS has an unused entry for {id}");
        }
        assert_eq!(core_label("some_new_core"), "some_new_core");
    }

    #[test]
    fn game_boy_offers_game_boy_cores_only() {
        assert_eq!(cores_for("gb"), ["gambatte", "mgba", "sameboy", "gearboy", "tgbdual", "vbam"]);
        for other in ["mupen64plus_next", "pcsx_rearmed", "flycast", "melonds", "snes9x", "mednafen_vb"] {
            assert!(!cores_for("gb").contains(&other), "{other} can't run Game Boy games");
        }
    }

    #[test]
    fn core_names_are_labelled_the_way_argosy_labels_them() {
        assert_eq!(core_slug("snes9x"), "snes9x");
        assert_eq!(core_slug("snes9x_libretro"), "snes9x");
        assert_eq!(core_slug("snes9x_libretro.so"), "snes9x");
        assert_eq!(core_slug("/cores/mgba_libretro.dll"), "mgba");
        assert_eq!(core_slug("C:\\RA\\cores\\mgba_libretro.dll"), "mgba");
    }

    #[test]
    fn raw_save_prefers_srm_over_a_newer_sav() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "Zelda.srm", "old");
        std::thread::sleep(std::time::Duration::from_millis(20));
        put(t.path(), "Zelda.sav", "new");
        assert_eq!(find_save(t.path(), "Zelda", &srm()).unwrap(), t.path().join("Zelda.srm"));
        std::fs::remove_file(t.path().join("Zelda.srm")).unwrap();
        assert_eq!(find_save(t.path(), "Zelda", &srm()).unwrap(), t.path().join("Zelda.sav"));
    }

    #[test]
    fn saves_and_states_are_sorted_the_way_retroarch_sorts_them() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "info/snes9x_libretro.info", "display_name = \"Nintendo - SNES (Snes9x)\"\ncorename = \"Snes9x\"\n");
        put(
            t.path(),
            "retroarch.cfg",
            "sort_savefiles_enable = \"true\"\nsort_savefiles_by_content_enable = \"true\"\nsort_savestates_enable = \"true\"\nsort_savestates_by_content_enable = \"true\"\n",
        );
        let l = layout(t.path(), Os::Linux, &PathCtx::default());
        let content = Path::new("/roms/snes/Zelda.sfc");
        assert_eq!(save_dir(&l, "snes9x", content), t.path().join("saves/snes/Snes9x"), "the content's folder comes first");
        assert_eq!(state_dir(&l, "snes9x", content), t.path().join("states/snes/Snes9x"));

        let t2 = tempfile::tempdir().unwrap();
        let l2 = layout(t2.path(), Os::Linux, &PathCtx::default());
        assert_eq!(save_dir(&l2, "snes9x", content), t2.path().join("saves"));
        assert_eq!(core_dir_name(&l2, "mgba"), "mGBA");
    }

    #[test]
    fn core_options_come_from_the_core_file_then_the_global_one_and_only_for_that_core() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("config/Genesis Plus GX")).unwrap();
        std::fs::write(
            t.path().join("config/Genesis Plus GX/Genesis Plus GX.opt"),
            "genesis_plus_gx_system_bram = \"per game\"\nsnes9x_overclock = \"x\"\n",
        )
        .unwrap();
        std::fs::write(
            t.path().join("retroarch-core-options.cfg"),
            "genesis_plus_gx_system_bram = \"per bios\"\ngenesis_plus_gx_cart_size = \"2meg\"\nmgba_x = \"1\"\n",
        )
        .unwrap();
        let l = layout(t.path(), Os::Linux, &PathCtx::default());
        assert_eq!(
            core_options(&l, "genesis_plus_gx"),
            [("genesis_plus_gx_cart_size".to_string(), "2meg".to_string()), ("genesis_plus_gx_system_bram".to_string(), "per game".to_string())]
        );
        assert!(core_options(&l, "flycast").is_empty());
    }
}
