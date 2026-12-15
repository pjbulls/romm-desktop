use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::profiles::{SaveMode, RETROARCH};
use crate::retroarch;
use crate::state::LocalRom;
use crate::sync::EmuEnv;
use crate::unit::{self, Identity, Route};
use crate::xbox;
use crate::xenia;

#[derive(Debug, Clone)]
pub enum Kind {
    Unit(Route),
    Raw { path: PathBuf, exists: bool },
    Xbox {
        image: PathBuf,
        save_id: String,
    },
    Folder { content: PathBuf, title_id: String },
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub label: String,
    pub kind: Kind,
    pub content_name: String,
}

const RETROARCH_UNIT_CORES: &[(&str, &[&str])] = &[
    ("gb", &["gambatte", "mgba", "vbam", "sameboy", "tgbdual"]),
    ("gbc", &["gambatte", "mgba", "vbam", "sameboy", "tgbdual"]),
    ("gba", &["mgba", "vbam", "gpsp", "vba_next"]),
    ("n64", &["mupen64plus_next", "parallel_n64"]),
    ("dreamcast", &["flycast"]),
    ("segacd", &["genesis_plus_gx"]),
    ("saturn", &["mednafen_saturn", "kronos", "yabause", "yabasanshiro"]),
];

pub fn is_unit_core(sigil_platform: &str, core: &str) -> bool {
    RETROARCH_UNIT_CORES.iter().any(|(p, cores)| *p == sigil_platform && cores.contains(&core))
}

pub fn plan(env: &EmuEnv, rom: &LocalRom, id: &Identity) -> Option<Plan> {
    env.profile.saves.as_ref()?;
    let content_name = rom
        .launch_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| rom.stem.clone());
    if env.profile.id == RETROARCH {
        return retroarch_plan(env, rom, id, content_name);
    }
    if env.profile.saves.as_ref().is_some_and(|r| r.mode == SaveMode::Hdd) {
        return xbox_plan(env, rom, id, content_name);
    }
    if env.profile.saves.as_ref().is_some_and(|r| r.mode == SaveMode::Folder) {
        return xenia_plan(env, rom, id, content_name);
    }
    let route = standalone_route(env, rom)?;
    Some(Plan { label: env.profile.id.clone(), kind: Kind::Unit(route), content_name })
}

fn xbox_plan(env: &EmuEnv, rom: &LocalRom, id: &Identity, content_name: String) -> Option<Plan> {
    if unit::platform_slug(&rom.platform_slug) != "xbox" {
        return None;
    }
    let kind = Kind::Xbox { image: xbox::xemu_hdd_path(&env.data_root), save_id: id.save_id.to_ascii_uppercase() };
    Some(Plan { label: env.profile.id.clone(), kind, content_name })
}

fn xenia_plan(env: &EmuEnv, rom: &LocalRom, id: &Identity, content_name: String) -> Option<Plan> {
    if unit::platform_slug(&rom.platform_slug) != "xbox360" {
        return None;
    }
    let kind = Kind::Folder { content: xenia::content_root(&env.data_root), title_id: xenia::title_id_of(id).unwrap_or_default() };
    Some(Plan { label: env.profile.id.clone(), kind, content_name })
}

fn standalone_route(env: &EmuEnv, rom: &LocalRom) -> Option<Route> {
    let platform = unit::platform_slug(&rom.platform_slug);
    let root = env.data_root.clone();
    let (layout, options) = match (env.profile.id.as_str(), platform.as_str()) {
        ("ppsspp", "psp") => ("ppsspp_standalone", vec![]),
        ("dolphin", "gamecube" | "wii") => ("dolphin_standalone", dolphin_options(&root, env.xdg_config.as_deref())),
        ("duckstation", "psx") => ("duckstation", duckstation_options(&root)),
        ("pcsx2", "ps2") => ("pcsx2_standalone", pcsx2_options(&root)),
        ("azahar", "3ds") => ("azahar", vec![]),
        ("rpcs3", "ps3") => ("rpcs3", vec![]),
        _ => return None,
    };
    Some(Route { layout: layout.into(), platform, root, options })
}

pub fn ini_section(text: &str, section: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut inside = false;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == section;
        } else if inside {
            if let Some((k, v)) = line.split_once('=') {
                out.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    out
}

fn settings(text: &str, section: &str, keys: &[(&str, Option<&[&str]>)]) -> Vec<(String, String)> {
    let map = ini_section(text, section);
    keys.iter()
        .filter_map(|(k, allowed)| {
            let v = map.get(*k)?.clone();
            let ok = !v.is_empty() && allowed.is_none_or(|a| a.contains(&v.as_str()));
            ok.then(|| (k.to_string(), v))
        })
        .collect()
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

const CARD_TYPES: &[&str] = &["PerGameTitle", "PerGame", "PerGameFileTitle", "Shared"];

fn duckstation_options(root: &Path) -> Vec<(String, String)> {
    let Some(text) = read(&root.join("settings.ini")) else { return vec![] };
    settings(&text, "MemoryCards", &[("Card1Type", Some(CARD_TYPES)), ("Card2Type", Some(CARD_TYPES))])
}

fn pcsx2_options(root: &Path) -> Vec<(String, String)> {
    let Some(text) = read(&root.join("inis/PCSX2.ini")) else { return vec![] };
    settings(&text, "MemoryCards", &[("Slot1_Filename", None), ("Slot2_Filename", None)])
}

pub fn dolphin_config_candidates(root: &Path, file: &str, xdg_config: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = vec![root.join("Config").join(file)];
    if let (Some(parent), Some(name)) = (root.parent(), root.file_name()) {
        if parent.file_name().is_some_and(|n| n == "data") {
            if let Some(app) = parent.parent() {
                candidates.push(app.join("config").join(name).join(file));
            }
        }
    }
    if let Some(cfg) = xdg_config {
        candidates.push(cfg.join("dolphin-emu").join(file));
    }
    candidates
}

fn dolphin_options(root: &Path, xdg_config: Option<&Path>) -> Vec<(String, String)> {
    let candidates = dolphin_config_candidates(root, "Dolphin.ini", xdg_config);
    let Some(text) = candidates.iter().find_map(|p| read(p)) else { return vec![] };
    settings(
        &text,
        "Core",
        &[("SlotA", Some(&["8", "1"])), ("MemoryCardSize", Some(&["-1", "4", "3", "2", "1", "0"]))],
    )
}

fn retroarch_plan(env: &EmuEnv, rom: &LocalRom, id: &Identity, content_name: String) -> Option<Plan> {
    let layout = env.retroarch.as_ref()?;
    let core = env.core.clone().or_else(|| retroarch::default_core(&rom.platform_slug).map(str::to_string))?;
    let platform = unit::platform_slug(&rom.platform_slug);
    let dirs = retroarch::save_dirs(layout, &core, &rom.launch_path);

    if is_unit_core(&platform, &core) {
        let options = retroarch::core_options(layout, &core);
        let mk = |root: &Path| Route { layout: core.clone(), platform: platform.clone(), root: root.to_path_buf(), options: options.clone() };
        let existing: Vec<&PathBuf> = dirs.iter().filter(|d| d.is_dir()).collect();
        let root = if existing.len() > 1 {
            existing
                .iter()
                .find(|d| matches!(unit::collect(&mk(d), id, &content_name, None), Ok(Some(_))))
                .copied()
                .unwrap_or(existing[0])
        } else {
            existing.first().copied().unwrap_or(&dirs[0])
        };
        return Some(Plan { label: core.clone(), kind: Kind::Unit(mk(root)), content_name });
    }

    let exts = env.profile.saves.as_ref().map(|r| r.extensions.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| vec!["srm".into()]);
    let (path, exists) = match retroarch::find_raw_save(layout, &rom.stem, &exts) {
        Some(p) => (p, true),
        None => (dirs[0].join(format!("{}.{}", rom.stem, exts[0])), false),
    };
    Some(Plan { label: core, kind: Kind::Raw { path, exists }, content_name })
}

#[cfg(test)]
mod table_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::{Os, PathCtx};
    use crate::profiles;

    fn rom(stem: &str, platform: &str) -> LocalRom {
        LocalRom {
            rom_id: 1,
            platform_slug: platform.into(),
            launch_path: PathBuf::from(format!("/roms/{platform}/{stem}.rom")),
            stem: stem.into(),
            ..Default::default()
        }
    }

    fn env(id: &str, root: &Path) -> EmuEnv {
        let retro = (id == "retroarch").then(|| retroarch::layout(root, Os::Linux, &PathCtx::default()));
        EmuEnv { profile: profiles::get(id).unwrap(), data_root: root.to_path_buf(), retroarch: retro, core: None, xdg_config: None }
    }

    fn unit_route(p: &Plan) -> &Route {
        match &p.kind {
            Kind::Unit(r) => r,
            other => panic!("expected a unit, got {other:?}"),
        }
    }

    #[test]
    fn every_standalone_emulator_routes_to_the_layout_argosy_uses() {
        let t = tempfile::tempdir().unwrap();
        for (emu, platform, layout, sigil_platform) in [
            ("ppsspp", "psp", "ppsspp_standalone", "psp"),
            ("dolphin", "ngc", "dolphin_standalone", "gamecube"),
            ("dolphin", "wii", "dolphin_standalone", "wii"),
            ("duckstation", "psx", "duckstation", "psx"),
            ("pcsx2", "ps2", "pcsx2_standalone", "ps2"),
            ("azahar", "3ds", "azahar", "3ds"),
            ("azahar", "new-nintendo-3ds", "azahar", "3ds"),
            ("rpcs3", "ps3", "rpcs3", "ps3"),
        ] {
            let p = plan(&env(emu, t.path()), &rom("g", platform), &Identity::default()).unwrap_or_else(|| panic!("{emu}/{platform}"));
            let r = unit_route(&p);
            assert_eq!((r.layout.as_str(), r.platform.as_str()), (layout, sigil_platform), "{emu}/{platform}");
            assert_eq!(r.root, t.path());
            assert_eq!(p.label, emu);
        }
    }

    #[test]
    fn an_emulator_is_not_routed_for_a_platform_it_does_not_play() {
        let t = tempfile::tempdir().unwrap();
        assert!(plan(&env("ppsspp", t.path()), &rom("g", "ps2"), &Identity::default()).is_none());
        assert!(plan(&env("xemu", t.path()), &rom("g", "ps2"), &Identity::default()).is_none());
    }

    #[test]
    fn xemu_reads_the_game_s_udata_folder_from_the_disk_image_xemu_is_set_up_with() {
        let t = tempfile::tempdir().unwrap();
        let id = Identity { save_id: "4d530004".into(), ..Default::default() };

        let p = plan(&env("xemu", t.path()), &rom("g", "xbox"), &id).unwrap();
        assert_eq!(p.label, "xemu");
        match &p.kind {
            Kind::Xbox { image, save_id } => {
                assert_eq!(image, &t.path().join("xbox_hdd.qcow2"));
                assert_eq!(save_id, "4D530004", "the title id is upper-case, as the zip's root folder is");
            }
            other => panic!("expected an Xbox save, got {other:?}"),
        }

        std::fs::write(t.path().join("xemu.toml"), "[sys.files]\nhdd_path = 'disks/mine.qcow2'\n").unwrap();
        let p = plan(&env("xemu", t.path()), &rom("g", "xbox"), &id).unwrap();
        assert!(matches!(&p.kind, Kind::Xbox { image, .. } if image == &t.path().join("disks/mine.qcow2")), "{p:?}");

        let p = plan(&env("xemu", t.path()), &rom("g", "xbox"), &Identity::default()).unwrap();
        assert!(matches!(&p.kind, Kind::Xbox { save_id, .. } if save_id.is_empty()));
    }

    #[test]
    fn content_name_is_the_file_the_emulator_loads() {
        let t = tempfile::tempdir().unwrap();
        let p = plan(&env("ppsspp", t.path()), &rom("Daxter (USA)", "psp"), &Identity::default()).unwrap();
        assert_eq!(p.content_name, "Daxter (USA).rom");
    }

    #[test]
    fn ini_sections_are_read_exactly() {
        let ini = "\u{feff}[Other]\nCard1Type = Wrong\n; comment\n[MemoryCards]\nCard1Type=Shared\nCard2Type = None\n\n[Next]\nCard1Type = No\n";
        let m = ini_section(ini, "MemoryCards");
        assert_eq!(m.get("Card1Type").map(String::as_str), Some("Shared"));
        assert_eq!(m.get("Card2Type").map(String::as_str), Some("None"));
        assert_eq!(m.len(), 2);
        assert!(ini_section(ini, "Absent").is_empty());
    }

    #[test]
    fn duckstation_card_settings_become_layout_options_and_unknown_values_are_dropped() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("settings.ini"), "[MemoryCards]\nCard1Type = Shared\nCard2Type = None\n").unwrap();
        let p = plan(&env("duckstation", t.path()), &rom("g", "psx"), &Identity::default()).unwrap();
        assert_eq!(unit_route(&p).options, [("Card1Type".to_string(), "Shared".to_string())]);
    }

    #[test]
    fn pcsx2_passes_the_cards_the_user_named() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("inis")).unwrap();
        std::fs::write(t.path().join("inis/PCSX2.ini"), "[MemoryCards]\nSlot1_Filename = Mcd002.ps2\nSlot2_Filename = Extra\n").unwrap();
        let p = plan(&env("pcsx2", t.path()), &rom("g", "ps2"), &Identity::default()).unwrap();
        assert_eq!(
            unit_route(&p).options,
            [("Slot1_Filename".to_string(), "Mcd002.ps2".to_string()), ("Slot2_Filename".to_string(), "Extra".to_string())]
        );
    }

    #[test]
    fn dolphin_settings_are_found_in_the_data_folder_or_a_flatpak_config_folder() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        std::fs::create_dir_all(a.join("Config")).unwrap();
        std::fs::write(a.join("Config/Dolphin.ini"), "[Core]\nSlotA = 1\nMemoryCardSize = 2\nSlotB = 255\n").unwrap();
        assert_eq!(dolphin_options(&a, None), [("SlotA".to_string(), "1".to_string()), ("MemoryCardSize".to_string(), "2".to_string())]);
        let data = t.path().join("app/data/dolphin-emu");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(t.path().join("app/config/dolphin-emu")).unwrap();
        std::fs::write(t.path().join("app/config/dolphin-emu/Dolphin.ini"), "[Core]\nSlotA = 8\n").unwrap();
        assert_eq!(dolphin_options(&data, None), [("SlotA".to_string(), "8".to_string())]);
        std::fs::write(a.join("Config/Dolphin.ini"), "[Core]\nSlotA = 255\n").unwrap();
        assert!(dolphin_options(&a, None).is_empty());
    }

    #[test]
    fn dolphin_config_is_looked_for_in_the_user_folder_then_beside_a_flatpak_data_folder_then_in_the_xdg_folder() {
        let p = |s: &str| std::path::PathBuf::from(s);
        let flatpak = p("/h/.var/app/org.DolphinEmu.dolphin-emu/data/dolphin-emu");
        assert_eq!(
            dolphin_config_candidates(&flatpak, "Dolphin.ini", Some(Path::new("/h/.config"))),
            [
                p("/h/.var/app/org.DolphinEmu.dolphin-emu/data/dolphin-emu/Config/Dolphin.ini"),
                p("/h/.var/app/org.DolphinEmu.dolphin-emu/config/dolphin-emu/Dolphin.ini"),
                p("/h/.config/dolphin-emu/Dolphin.ini"),
            ]
        );
        assert_eq!(
            dolphin_config_candidates(Path::new("/h/.local/share/dolphin-emu"), "RetroAchievements.ini", Some(Path::new("/x"))),
            [p("/h/.local/share/dolphin-emu/Config/RetroAchievements.ini"), p("/x/dolphin-emu/RetroAchievements.ini")]
        );
        assert_eq!(dolphin_config_candidates(Path::new("/h/.dolphin-emu"), "Dolphin.ini", None), [p("/h/.dolphin-emu/Config/Dolphin.ini")]);
    }

    #[test]
    fn dolphin_settings_are_found_in_the_xdg_config_folder_when_the_data_folder_has_none() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("share/dolphin-emu");
        std::fs::create_dir_all(&data).unwrap();
        let xdg = t.path().join("config");
        std::fs::create_dir_all(xdg.join("dolphin-emu")).unwrap();
        std::fs::write(xdg.join("dolphin-emu/Dolphin.ini"), "[Core]\nSlotA = 8\n").unwrap();
        let slot_a = |v: &str| vec![("SlotA".to_string(), v.to_string())];

        assert_eq!(dolphin_options(&data, Some(&xdg)), slot_a("8"));
        assert!(dolphin_options(&data, None).is_empty(), "an XDG folder that isn't given isn't looked in");
        std::fs::create_dir_all(data.join("Config")).unwrap();
        std::fs::write(data.join("Config/Dolphin.ini"), "[Core]\nSlotA = 1\n").unwrap();
        assert_eq!(dolphin_options(&data, Some(&xdg)), slot_a("1"));
    }

    #[test]
    fn a_dolphin_route_takes_its_settings_from_the_environments_xdg_folder() {
        let t = tempfile::tempdir().unwrap();
        let xdg = t.path().join("config");
        std::fs::create_dir_all(xdg.join("dolphin-emu")).unwrap();
        std::fs::write(xdg.join("dolphin-emu/Dolphin.ini"), "[Core]\nSlotA = 8\nMemoryCardSize = 2\n").unwrap();
        let mut e = env("dolphin", &t.path().join("share/dolphin-emu"));
        let options = |e: &EmuEnv| standalone_route(e, &rom("Melee", "gamecube")).unwrap().options;

        assert!(options(&e).is_empty());
        e.xdg_config = Some(xdg);
        assert_eq!(options(&e), [("SlotA".to_string(), "8".to_string()), ("MemoryCardSize".to_string(), "2".to_string())]);
    }

    #[test]
    fn retroarch_routes_the_cores_argosy_routes_as_units_and_the_rest_raw() {
        let t = tempfile::tempdir().unwrap();
        let mut e = env("retroarch", t.path());
        for (platform, core, unit) in [
            ("gb", "gambatte", true),
            ("gbc", "mgba", true),
            ("gb", "gearboy", false), // Argosy has no layout for it
            ("n64", "mupen64plus_next", true),
            ("n64", "parallel_n64", true),
            ("dc", "flycast", true),
            ("segacd", "genesis_plus_gx", true),
            ("genesis", "genesis_plus_gx", false), // only Mega-CD games keep a backup RAM
            ("segacd", "picodrive", false),
            ("snes", "snes9x", false),
            ("psx", "pcsx_rearmed", false), // built-in-only layout in Argosy, raw under RetroArch
        ] {
            e.core = Some(core.into());
            let p = plan(&e, &rom("g", platform), &Identity::default()).unwrap();
            assert_eq!(matches!(p.kind, Kind::Unit(_)), unit, "{platform}/{core}");
            assert_eq!(p.label, core, "RomM is told the core's name");
        }
    }

    #[test]
    fn retroarch_without_an_explicit_core_uses_the_platform_default() {
        let t = tempfile::tempdir().unwrap();
        let p = plan(&env("retroarch", t.path()), &rom("Zelda", "snes"), &Identity::default()).unwrap();
        assert_eq!(p.label, "snes9x");
        match p.kind {
            Kind::Raw { path, exists } => {
                assert_eq!(path, t.path().join("saves/Zelda.srm"));
                assert!(!exists);
            }
            k => panic!("{k:?}"),
        }
    }

    #[test]
    fn retroarch_raw_save_is_found_even_when_retroarch_sorted_it_into_a_folder() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("saves/Snes9x")).unwrap();
        std::fs::write(t.path().join("saves/Snes9x/Zelda.sav"), "x").unwrap();
        let p = plan(&env("retroarch", t.path()), &rom("Zelda", "snes"), &Identity::default()).unwrap();
        match p.kind {
            Kind::Raw { path, exists } => {
                assert_eq!(path, t.path().join("saves/Snes9x/Zelda.sav"));
                assert!(exists);
            }
            k => panic!("{k:?}"),
        }
    }

    #[test]
    fn a_new_raw_save_goes_where_retroarch_would_write_it() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("retroarch.cfg"), "sort_savefiles_enable = \"true\"\n").unwrap();
        let p = plan(&env("retroarch", t.path()), &rom("Zelda", "snes"), &Identity::default()).unwrap();
        match p.kind {
            Kind::Raw { path, exists } => {
                assert_eq!(path, t.path().join("saves/Snes9x/Zelda.srm"));
                assert!(!exists);
            }
            k => panic!("{k:?}"),
        }
    }
}
