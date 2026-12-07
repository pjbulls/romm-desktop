//! `RETROARCH_UNIT_CORES` held against Argosy's table, and what happens to a core it doesn't list.
//!
//! This app routes a libretro core through Sigil (a unit, pushed to RomM as a neutral save) only where Argosy
//! does, because a save one of them pushes can only be read back by the other if both agree on its layout. So a
//! difference between the two tables has to be a decision, and these tests are where it is written down.

use romm_core::paths::{Os, PathCtx};
use romm_core::profiles;
use romm_core::retroarch;
use romm_core::route::{self, Kind};
use romm_core::state::LocalRom;
use romm_core::sync::EmuEnv;
use romm_core::unit::Identity;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Argosy's `SigilSaveHandler.LIBRETRO_LAYOUTS` (the cores it routes under RetroArch) at argosy-launcher `82e7b02`
/// (v3.3.0), which pins argosy-sigil `8a2ed92`, the one vendored here. Keyed by Sigil's platform: Argosy's `scd` is
/// Sigil's `segacd`. Replace it, and look at the failures, when Argosy moves. (`BUILTIN_LIBRETRO_LAYOUTS` is for
/// Argosy's own libretro frontend on Android, not RetroArch, so it isn't here.)
const ARGOSY_LIBRETRO_LAYOUTS: &[(&str, &[&str])] = &[
    ("saturn", &["mednafen_saturn", "kronos", "yabause", "yabasanshiro"]),
    ("segacd", &["genesis_plus_gx"]),
    ("dreamcast", &["flycast"]),
    ("gb", &["gambatte", "mgba", "vbam", "sameboy", "tgbdual", "armgba"]),
    ("gbc", &["gambatte", "mgba", "vbam", "sameboy", "tgbdual", "armgba"]),
    ("gba", &["mgba", "vbam", "gpsp", "vba_next"]),
    ("n64", &["mupen64plus_next", "parallel_n64"]),
    ("wii", &["dolphin"]),
    ("psp", &["ppsspp"]),
    ("3ds", &["citra"]),
];

fn pairs(table: &[(&str, &[&str])]) -> BTreeSet<(String, String)> {
    table.iter().flat_map(|(p, cores)| cores.iter().map(move |c| (p.to_string(), c.to_string()))).collect()
}

fn pair(p: &str, c: &str) -> (String, String) {
    (p.to_string(), c.to_string())
}

#[test]
fn this_apps_table_is_argosys_minus_the_gaps_that_are_on_purpose() {
    let ours = pairs(route::unit_core_table());
    let argosys = pairs(ARGOSY_LIBRETRO_LAYOUTS);

    let only_here: Vec<_> = ours.difference(&argosys).collect();
    assert!(only_here.is_empty(), "routed here but not by Argosy, so nothing else can read what it pushes: {only_here:?}");

    let only_argosy: BTreeSet<_> = argosys.difference(&ours).cloned().collect();
    let on_purpose: BTreeSet<_> = [
        // An Android core; RetroArch on a desktop has no such thing.
        pair("gb", "armgba"),
        pair("gbc", "armgba"),
        // Their saves are PSP/SAVEDATA, the Wii title folders and the 3DS's sdmc tree. Argosy's roots are the plain
        // save folder for `ppsspp` and `dolphin`, so a table entry would do; not added without a real RetroArch to
        // run them against, since it is new sync coverage. `citra` is not a table entry's worth: Argosy's root for
        // it is `<save folder>/Citra` (`withUserDir`), which `route::plan` doesn't add.
        pair("wii", "dolphin"),
        pair("psp", "ppsspp"),
        pair("3ds", "citra"),
    ]
    .into_iter()
    .collect();
    assert_eq!(only_argosy, on_purpose, "a difference with Argosy's table that this test doesn't know of");
}

// ---- a bump of Sigil -----------------------------------------------------------------------------------

/// Pairs argosy-sigil `8a2ed92` can turn into a unit and Argosy's table of `82e7b02` doesn't route: its sync layer
/// takes a platform's carts whatever the core (`sync.c`: NDS, Mega Drive/32X/Master System/Game Gear, which RomM
/// 5.5.0-beta.2 and later also convert on download), and names the layouts `melonds`, `desmume`, `picodrive`. GBA
/// was on this list until Argosy v3.1.2 routed it. Where Argosy goes after a bump is its to say; these are the
/// places to look, and what a core there does until then.
const SIGIL_CAN_SYNC_BEYOND_ARGOSYS_TABLE: &[(&str, &str, &str)] = &[
    // (RomM's platform slug, core, Sigil's platform)
    ("nds", "melonds", "nds"),
    ("nds", "desmume", "nds"),
    ("genesis", "genesis_plus_gx", "genesis"),
    ("genesis", "picodrive", "genesis"),
    ("wii", "dolphin", "wii"),
    ("psp", "ppsspp", "psp"),
    ("3ds", "citra", "3ds"),
];

fn retroarch_env(core: &str) -> EmuEnv {
    let root = PathBuf::from("/nonexistent/retroarch");
    EmuEnv {
        profile: profiles::get("retroarch").unwrap(),
        data_root: root.clone(),
        retroarch: Some(retroarch::layout(&root, Os::Linux, &PathCtx::default())),
        core: Some(core.into()),
        xdg_config: None,
    }
}

fn rom(slug: &str) -> LocalRom {
    LocalRom { rom_id: 1, platform_slug: slug.into(), launch_path: PathBuf::from(format!("/roms/{slug}/Game.rom")), stem: "Game".into(), ..Default::default() }
}

#[test]
fn a_core_this_table_does_not_list_is_a_plain_save_file_which_refuses_a_neutral_save() {
    // `readable_save` (snapshot_sync.rs) turns a neutral save away from anything that isn't a Sigil unit, which is
    // what stops a save Argosy pushes for one of these, once it routes them, being written as a plain file.
    for (slug, core, sigil_platform) in SIGIL_CAN_SYNC_BEYOND_ARGOSYS_TABLE {
        assert!(!route::is_unit_core(sigil_platform, core), "{core} on {slug} is routed here now: update this list");
        let plan = route::plan(&retroarch_env(core), &rom(slug), &Identity::default()).expect("a plan: RetroArch keeps a save file");
        assert!(matches!(plan.kind, Kind::Raw { .. }), "{core} on {slug}: {:?}", plan.kind);
    }
}

#[test]
fn a_core_this_table_lists_is_routed_as_a_unit_under_its_own_layout() {
    for (sigil_platform, cores) in route::unit_core_table() {
        for core in *cores {
            // RomM's slug for the platform: only a Dreamcast's differs from Sigil's here.
            let slug = if *sigil_platform == "dreamcast" { "dc" } else { sigil_platform };
            let plan = route::plan(&retroarch_env(core), &rom(slug), &Identity::default()).unwrap_or_else(|| panic!("no plan for {core} on {slug}"));
            match plan.kind {
                Kind::Unit(r) => assert_eq!((r.layout.as_str(), r.platform.as_str()), (*core, *sigil_platform)),
                other => panic!("{core} on {slug} is not a unit: {other:?}"),
            }
        }
    }
}
