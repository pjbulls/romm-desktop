mod common;

use common::*;
use romm_core::saves;
use romm_core::unit::{self, Identity, Route, Shape};


fn psp_identity() -> Identity {
    Identity { platform: "psp".into(), title_id: "ULUS10064".into(), save_id: "ULUS10064".into(), ..Default::default() }
}

fn psp_route(root: &std::path::Path) -> Route {
    Route { layout: "ppsspp_standalone".into(), platform: "psp".into(), root: root.to_path_buf(), options: vec![], sd_card: None, profile: None, moved: vec![], cards: Default::default() }
}

#[test]
fn psp_unit_is_exactly_what_argosy_uploads() {
    let t = tempfile::tempdir().unwrap();
    psp_memory_stick(t.path());

    let u = unit::collect(&psp_route(&t.path().join("PSP")), &psp_identity(), "Crisis Core (USA).iso", None).unwrap().expect("saves exist");

    assert_eq!(u.shape, Shape::Folder);
    assert_eq!(u.artifact, "ULUS10064.zip");
    assert_eq!(
        zip_entries(&u.data).into_iter().filter(|n| !n.ends_with('/')).collect::<Vec<_>>(),
        [
            "ULUS10064DATA00/DATA.BIN",
            "ULUS10064DATA00/ICON0.PNG",
            "ULUS10064DATA00/PARAM.SFO",
            "ULUS10064SETTINGS/OPT.BIN",
            "ULUS10064SETTINGS/PARAM.SFO",
        ]
    );
    assert_eq!(u.content_hash, PSP_HASH);
    assert_eq!(unit::content_hash(&u.data), PSP_HASH);
}

#[test]
fn psp_root_may_be_the_psp_folder_or_the_memory_stick_around_it() {
    let t = tempfile::tempdir().unwrap();
    psp_memory_stick(t.path());
    for root in [t.path().to_path_buf(), t.path().join("PSP")] {
        let u = unit::collect(&psp_route(&root), &psp_identity(), "x.iso", None).unwrap().unwrap();
        assert_eq!(u.content_hash, PSP_HASH, "root {}", root.display());
    }
}

#[test]
fn a_game_with_no_saves_collects_nothing() {
    let t = tempfile::tempdir().unwrap();
    psp_memory_stick(t.path());
    let other = Identity { title_id: "NPJH50000".into(), save_id: "NPJH50000".into(), ..psp_identity() };
    assert!(unit::collect(&psp_route(&t.path().join("PSP")), &other, "x.iso", None).unwrap().is_none());
    assert!(unit::collect(&psp_route(&t.path().join("nope")), &psp_identity(), "x.iso", None).unwrap().is_none());
}

#[test]
fn restoring_a_unit_recreates_the_save_folders_and_leaves_everything_else_alone() {
    let src = tempfile::tempdir().unwrap();
    psp_memory_stick(src.path());
    let u = unit::collect(&psp_route(&src.path().join("PSP")), &psp_identity(), "x.iso", None).unwrap().unwrap();

    let dst = tempfile::tempdir().unwrap();
    write(dst.path(), "PSP/SAVEDATA/ULES00001DATA00/DATA.BIN", b"theirs");
    write(dst.path(), "PSP/SAVEDATA/ULES00001DATA00/PARAM.SFO", &psp_save_sfo());
    write(dst.path(), "PSP/SAVEDATA/ULUS10064/PARAM.SFO", &psp_install_sfo());
    write(dst.path(), "PSP/SAVEDATA/ULUS10064/DATA.BIN", b"installed");
    write(dst.path(), "PSP/SAVEDATA/ULUS10064DATA00/PARAM.SFO", &psp_save_sfo());
    write(dst.path(), "PSP/SAVEDATA/ULUS10064DATA00/STALE.BIN", b"stale");

    let route = psp_route(&dst.path().join("PSP"));
    unit::restore(&route, &psp_identity(), "x.iso", &u.data, None, None).unwrap();

    let sd = dst.path().join("PSP/SAVEDATA");
    assert_eq!(std::fs::read(sd.join("ULUS10064DATA00/DATA.BIN")).unwrap(), vec![b'A'; 300]);
    assert_eq!(std::fs::read(sd.join("ULUS10064SETTINGS/OPT.BIN")).unwrap(), vec![b'B'; 120]);
    assert!(!sd.join("ULUS10064DATA00/STALE.BIN").exists(), "a file the unit lacks is dropped, as Argosy does");
    assert_eq!(std::fs::read(sd.join("ULUS10064/DATA.BIN")).unwrap(), b"installed", "installed game data is not a save");
    assert_eq!(std::fs::read(sd.join("ULES00001DATA00/DATA.BIN")).unwrap(), b"theirs", "another game's save is untouched");

    let again = unit::collect(&route, &psp_identity(), "x.iso", None).unwrap().unwrap();
    assert_eq!(again.content_hash, PSP_HASH);
}

#[test]
fn sync_state_marks_a_save_unchanged_until_it_really_changes() {
    let t = tempfile::tempdir().unwrap();
    psp_memory_stick(t.path());
    let route = psp_route(&t.path().join("PSP"));
    let first = unit::collect(&route, &psp_identity(), "x.iso", None).unwrap().unwrap();
    assert!(first.changed, "no earlier sync: everything is new");

    let second = unit::collect(&route, &psp_identity(), "x.iso", Some(&first.state)).unwrap().unwrap();
    assert!(!second.changed, "same saves, same state: nothing to upload");

    write(t.path(), "PSP/SAVEDATA/ULUS10064DATA00/DATA.BIN", &[b'Q'; 300]);
    let third = unit::collect(&route, &psp_identity(), "x.iso", Some(&first.state)).unwrap().unwrap();
    assert!(third.changed);
    assert_ne!(third.content_hash, first.content_hash);
}

fn route(layout: &str, platform: &str, root: &std::path::Path) -> Route {
    Route { layout: layout.into(), platform: platform.into(), root: root.to_path_buf(), options: vec![], sd_card: None, profile: None, moved: vec![], cards: Default::default() }
}

fn entries(u: &unit::Unit) -> Vec<String> {
    zip_entries(&u.data).into_iter().filter(|n| !n.ends_with('/')).collect()
}

#[test]
fn gamecube_unit_is_a_flat_zip_of_only_this_games_gci_files() {
    let t = tempfile::tempdir().unwrap();
    dolphin_gc_folder(t.path());
    let id = Identity { platform: "gamecube".into(), title_id: "47414C45".into(), save_id: "GALE".into(), ..Default::default() };
    let u = unit::collect(&route("dolphin_standalone", "gamecube", t.path()), &id, "Melee.iso", None).unwrap().unwrap();
    assert_eq!(u.shape, Shape::Multi);
    assert_eq!(u.artifact, "Melee.zip");
    assert_eq!(entries(&u), ["01-GALE-melee_opts.gci", "01-GALE-melee_save.gci"]);
    assert_eq!(u.content_hash, GC_HASH);
}

#[test]
fn wii_unit_is_the_titles_data_folder_under_its_code() {
    let t = tempfile::tempdir().unwrap();
    wii_title(t.path());
    let id = Identity { platform: "wii".into(), title_id: "52534245".into(), save_id: "00010000/52534245".into(), ..Default::default() };
    let u = unit::collect(&route("dolphin_standalone", "wii", t.path()), &id, "Wii Sports.wbfs", None).unwrap().unwrap();
    assert_eq!(u.shape, Shape::Folder);
    assert_eq!(entries(&u), ["52534245/data/banner.bin", "52534245/data/rs_save.dat"]);
    assert_eq!(u.content_hash, "04f159dfa73cb6fe2108e5d17d593c78");
}

#[test]
fn ps1_unit_is_one_per_game_raw_card_whether_the_card_is_per_game_or_shared() {
    let id = Identity { platform: "psx".into(), title_id: "SLUS-00839".into(), save_id: "SLUS-00839".into(), ..Default::default() };

    let per_game = tempfile::tempdir().unwrap();
    write(per_game.path(), "memcards/Tony Hawk 2_1.mcd", &ps1_card(&[("BASLUS-00839TH2", 1)]));
    let a = unit::collect(&route("duckstation", "psx", per_game.path()), &id, "Tony Hawk 2.chd", None).unwrap().unwrap();
    assert_eq!(a.shape, Shape::Single);
    assert_eq!(a.data.len(), 128 * 1024);
    assert_eq!(a.content_hash, "70668b15aa2b9a9d3be998c4eb3bfe9f");

    let shared = tempfile::tempdir().unwrap();
    write(shared.path(), "memcards/shared_card_1.mcd", &ps1_card(&[("BASLUS-00839TH2", 1), ("BASLUS-01041CROSS", 2)]));
    let mut r = route("duckstation", "psx", shared.path());
    r.options = vec![("Card1Type".into(), "Shared".into())];
    let b = unit::collect(&r, &id, "Tony Hawk 2.chd", None).unwrap().unwrap();
    assert_eq!(b.content_hash, a.content_hash, "same save, same unit, however the card is shared");
}

#[test]
fn azahar_unit_holds_save_metadata_and_extdata_but_not_installed_content() {
    let t = tempfile::tempdir().unwrap();
    azahar_sdmc(t.path());
    let id = Identity { platform: "3ds".into(), title_id: "000400000017C400".into(), save_id: "00040000/0017c400".into(), ..Default::default() };
    let u = unit::collect(&route("azahar", "3ds", t.path()), &id, "Game.3ds", None).unwrap().unwrap();
    assert_eq!(u.shape, Shape::Folder);
    assert_eq!(
        entries(&u),
        [
            "00040000/0017c400/data/00000001.metadata",
            "00040000/0017c400/data/00000001/save.bin",
            "00040000/0017c400/extdata/user.bin",
        ]
    );
    assert_eq!(u.content_hash, "ede67431d4954184e1b4b778734d8da0");
    assert_eq!(u.extension(), "zip");
}

#[test]
fn restoring_each_emulators_unit_on_another_machine_gives_back_the_same_unit() {
    struct Case {
        layout: &'static str,
        platform: &'static str,
        id: Identity,
        content: &'static str,
        fixture: fn(&std::path::Path),
        seed: fn(&std::path::Path),
    }
    let cases = [
        Case {
            layout: "dolphin_standalone",
            platform: "gamecube",
            id: Identity { platform: "gamecube".into(), title_id: "47414C45".into(), save_id: "GALE".into(), ..Default::default() },
            content: "Melee.iso",
            fixture: dolphin_gc_folder,
            seed: |r| std::fs::create_dir_all(r.join("GC/USA/Card A")).unwrap(),
        },
        Case {
            layout: "dolphin_standalone",
            platform: "wii",
            id: Identity { platform: "wii".into(), title_id: "52534245".into(), save_id: "00010000/52534245".into(), ..Default::default() },
            content: "Wii Sports.wbfs",
            fixture: wii_title,
            seed: |_| {},
        },
        Case {
            layout: "duckstation",
            platform: "psx",
            id: Identity { platform: "psx".into(), title_id: "SLUS-00839".into(), save_id: "SLUS-00839".into(), ..Default::default() },
            content: "Tony Hawk 2.chd",
            fixture: |r| write(r, "memcards/Tony Hawk 2_1.mcd", &ps1_card(&[("BASLUS-00839TH2", 1)])),
            seed: |r| write(r, "memcards/Tony Hawk 2_1.mcd", &ps1_card(&[])),
        },
        Case {
            layout: "azahar",
            platform: "3ds",
            id: Identity { platform: "3ds".into(), title_id: "000400000017C400".into(), save_id: "00040000/0017c400".into(), ..Default::default() },
            content: "Game.3ds",
            fixture: azahar_sdmc,
            seed: |_| {},
        },
    ];
    for c in cases {
        let src = tempfile::tempdir().unwrap();
        (c.fixture)(src.path());
        let from = unit::collect(&route(c.layout, c.platform, src.path()), &c.id, c.content, None).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        (c.seed)(dst.path());
        let r = route(c.layout, c.platform, dst.path());
        let restored = unit::restore(&r, &c.id, c.content, &from.data, None, None).unwrap_or_else(|e| panic!("{}/{}: {e}", c.layout, c.platform));

        let back = unit::collect(&r, &c.id, c.content, Some(&restored.state)).unwrap().unwrap_or_else(|| panic!("{}/{}: nothing after restore", c.layout, c.platform));
        assert_eq!(back.identity_hash, from.identity_hash, "{}/{}: same save after the round trip", c.layout, c.platform);
        assert!(!back.changed, "{}/{}: restore records the state, so nothing looks changed", c.layout, c.platform);
    }
}

#[test]
fn a_standalone_emulator_with_no_files_yet_has_no_save_not_an_error() {
    let t = tempfile::tempdir().unwrap();
    let ps2 = Identity { platform: "ps2".into(), title_id: "SLUS-20370".into(), save_id: "BASLUS-20370".into(), ..Default::default() };
    std::fs::create_dir_all(t.path().join("memcards")).unwrap();
    assert!(unit::collect(&route("pcsx2_standalone", "ps2", t.path()), &ps2, "Kingdom Hearts.iso", None).unwrap().is_none());
}

#[test]
fn on_a_brand_new_machine_restore_creates_the_layout_each_emulator_expects() {
    let n3 = "sdmc/Nintendo 3DS/00000000000000000000000000000000/00000000000000000000000000000000";
    struct Fresh {
        layout: &'static str,
        platform: &'static str,
        id: Identity,
        content: &'static str,
        fixture: fn(&std::path::Path),
        root: &'static str,
        expected: Vec<String>,
    }
    let cases = vec![
        Fresh {
            layout: "ppsspp_standalone",
            platform: "psp",
            id: Identity { platform: "psp".into(), title_id: "ULUS10064".into(), save_id: "ULUS10064".into(), ..Default::default() },
            content: "x.iso",
            fixture: psp_memory_stick,
            root: "data/PSP",
            expected: ["DATA00/DATA.BIN", "DATA00/ICON0.PNG", "DATA00/PARAM.SFO", "SETTINGS/OPT.BIN", "SETTINGS/PARAM.SFO"]
                .iter()
                .map(|f| format!("data/PSP/SAVEDATA/ULUS10064{f}"))
                .collect(),
        },
        Fresh {
            layout: "dolphin_standalone",
            platform: "gamecube",
            id: Identity { platform: "gamecube".into(), title_id: "47414C45".into(), save_id: "GALE".into(), ..Default::default() },
            content: "Melee.iso",
            fixture: dolphin_gc_folder,
            root: "data",
            expected: vec!["data/GC/USA/Card A/01-GALE-melee_opts.gci".into(), "data/GC/USA/Card A/01-GALE-melee_save.gci".into()],
        },
        Fresh {
            layout: "dolphin_standalone",
            platform: "wii",
            id: Identity { platform: "wii".into(), title_id: "52534245".into(), save_id: "00010000/52534245".into(), ..Default::default() },
            content: "w.wbfs",
            fixture: wii_title,
            root: "data",
            expected: vec!["data/Wii/title/00010000/52534245/data/banner.bin".into(), "data/Wii/title/00010000/52534245/data/rs_save.dat".into()],
        },
        Fresh {
            layout: "duckstation",
            platform: "psx",
            id: Identity { platform: "psx".into(), title_id: "SLUS-00839".into(), save_id: "SLUS-00839".into(), ..Default::default() },
            content: "Tony Hawk 2.chd",
            fixture: |p| write(p, "memcards/Tony Hawk 2_1.mcd", &ps1_card(&[("BASLUS-00839TH2", 1)])),
            root: "data",
            expected: vec!["data/memcards/Tony Hawk 2_1.mcd".into()],
        },
        Fresh {
            layout: "azahar",
            platform: "3ds",
            id: Identity { platform: "3ds".into(), title_id: "000400000017C400".into(), save_id: "00040000/0017c400".into(), ..Default::default() },
            content: "g.3ds",
            fixture: azahar_sdmc,
            root: "data",
            expected: vec![
                format!("data/{n3}/extdata/00000000/000017C4/user.bin"),
                format!("data/{n3}/title/00040000/0017c400/data/00000001.metadata"),
                format!("data/{n3}/title/00040000/0017c400/data/00000001/save.bin"),
            ],
        },
    ];
    for Fresh { layout, platform, id, content, fixture, root, expected } in cases {
        let src = tempfile::tempdir().unwrap();
        fixture(src.path());
        let from = unit::collect(&route(layout, platform, src.path()), &id, content, None).unwrap().unwrap();

        let base = tempfile::tempdir().unwrap();
        unit::restore(&route(layout, platform, &base.path().join(root)), &id, content, &from.data, None, None)
            .unwrap_or_else(|e| panic!("{layout}/{platform}: {e}"));

        let mut landed: Vec<String> = Vec::new();
        let mut stack = vec![base.path().to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    landed.push(p.strip_prefix(base.path()).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        landed.sort();
        assert_eq!(landed, expected, "{layout}/{platform}");
    }
}

#[test]
fn a_games_id_is_read_from_inside_its_disc_image() {
    let t = tempfile::tempdir().unwrap();
    let iso = t.path().join("Game.iso");
    std::fs::write(&iso, psp_disc("ULUS-10064")).unwrap();
    let id = unit::identify(&iso, "psp");
    assert_eq!((id.title_id.as_str(), id.save_id.as_str(), id.raw_serial.as_str()), ("ULUS10064", "ULUS10064", "ULUS-10064"));
    assert_eq!(id.platform, "psp");

    let junk = t.path().join("Other.iso");
    std::fs::write(&junk, iso9660(&[("README.TXT", b"hello")])).unwrap();
    assert!(!unit::identify(&junk, "psp").has_id());
}

#[test]
fn dreamcast_saves_on_a_shared_vmu_belong_to_no_game_until_claimed() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "vmu_save_A1.bin", &vmu_with_both());
    let id = Identity { platform: "dreamcast".into(), ..Default::default() };
    let r = Route { layout: "flycast".into(), platform: "dreamcast".into(), root: t.path().to_path_buf(), options: vec![], sd_card: None, profile: None, moved: vec![], cards: Default::default() };

    let first = unit::collect_claiming(&r, &id, "Some Game.gdi", None, &[]).unwrap();
    assert!(first.unit.is_none(), "nothing is the game's yet");
    assert_eq!(first.unowned, ["MYGAME_SAV", "OTHER_SAV"]);

    let claimed = unit::collect_claiming(&r, &id, "Some Game.gdi", None, &["MYGAME_SAV".to_string()]).unwrap();
    let u = claimed.unit.expect("the claimed save is now this game's");
    assert_eq!((u.shape, u.data.len(), u.artifact.as_str()), (Shape::Single, 128 * 1024, "vmu_A1.bin"));
    assert_eq!(u.content_hash, VMU_CLAIMED_HASH);
    assert_eq!(claimed.unowned, ["OTHER_SAV"]);

    let later = unit::collect_claiming(&r, &id, "Some Game.gdi", Some(&u.state), &[]).unwrap();
    assert_eq!(later.unit.expect("still this game's").content_hash, VMU_CLAIMED_HASH);
    assert_eq!(later.unowned, ["OTHER_SAV"]);
}

fn at(secs: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)
}

fn set_mtime(path: &std::path::Path, secs: u64) {
    std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(at(secs)).unwrap();
}

const LONG_AGO: u64 = 1_000_000_000;

#[test]
fn the_time_of_a_game_with_its_own_files_is_the_newest_of_those_and_not_another_games() {
    let t = tempfile::tempdir().unwrap();
    psp_memory_stick(t.path());
    let sd = t.path().join("PSP/SAVEDATA");
    for f in ["ULUS10064DATA00/PARAM.SFO", "ULUS10064DATA00/DATA.BIN", "ULUS10064DATA00/ICON0.PNG", "ULUS10064SETTINGS/PARAM.SFO"] {
        set_mtime(&sd.join(f), LONG_AGO);
    }
    set_mtime(&sd.join("ULUS10064SETTINGS/OPT.BIN"), LONG_AGO + 500); // the newest of this game's
    set_mtime(&sd.join("ULUS10064/DATA.BIN"), LONG_AGO + 9_000); // its installed data: not a save
    set_mtime(&sd.join("ULES00001DATA00/DATA.BIN"), LONG_AGO + 9_000); // another game's save

    let got = unit::newest_mtime(&psp_route(&t.path().join("PSP")), &psp_identity(), "Crisis Core (USA).iso");
    assert_eq!(got, Some(at(LONG_AGO + 500)));
}

#[test]
fn the_time_of_a_dreamcast_save_is_that_of_the_shared_vmu_it_is_on() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "vmu_save_A1.bin", &vmu_with_both());
    set_mtime(&t.path().join("vmu_save_A1.bin"), LONG_AGO);
    let id = Identity { platform: "dreamcast".into(), ..Default::default() };

    let got = unit::newest_mtime(&route("flycast", "dreamcast", t.path()), &id, "Some Game.gdi");
    assert_eq!(got, Some(at(LONG_AGO)), "the card's time, not the time of asking");
}

#[test]
fn the_time_of_a_gamecube_save_is_that_of_the_newest_file_in_the_card_folder() {
    let t = tempfile::tempdir().unwrap();
    dolphin_gc_folder(t.path());
    let card = t.path().join("GC/USA/Card A");
    set_mtime(&card.join("01-GALE-gzle.gci"), LONG_AGO);
    set_mtime(&card.join("01-GALE-opts.gci"), LONG_AGO + 100);
    set_mtime(&card.join("01-GZLE-zelda.gci"), LONG_AGO + 200); // another game's, written later
    let id = Identity { platform: "gamecube".into(), title_id: "47414C45".into(), save_id: "GALE".into(), ..Default::default() };

    let got = unit::newest_mtime(&route("dolphin_standalone", "gamecube", t.path()), &id, "Melee.iso");
    assert_eq!(got, Some(at(LONG_AGO + 200)));
}

#[test]
fn there_is_no_time_for_saves_that_are_not_there() {
    let t = tempfile::tempdir().unwrap();
    let id = Identity { platform: "dreamcast".into(), ..Default::default() };
    assert_eq!(unit::newest_mtime(&route("flycast", "dreamcast", t.path()), &id, "Some Game.gdi"), None, "an empty folder");
    assert_eq!(unit::newest_mtime(&route("flycast", "dreamcast", &t.path().join("missing")), &id, "Some Game.gdi"), None, "no folder");
}

#[test]
fn only_systems_whose_saves_carry_no_game_id_have_unowned_saves() {
    for p in ["segacd", "dreamcast", "saturn"] {
        assert!(unit::has_unowned_saves(p), "{p}");
    }
    for p in ["psp", "psx", "gamecube", "gb", "n64"] {
        assert!(!unit::has_unowned_saves(p), "{p}");
    }
}

fn raw_cd(iso: &[u8], mode: u8) -> Vec<u8> {
    let at = if mode == 1 { 16 } else { 24 };
    iso.chunks(2048)
        .flat_map(|s| {
            let mut sec = vec![0u8; 2352];
            sec[1..11].fill(0xFF);
            sec[15] = mode;
            sec[at..at + s.len()].copy_from_slice(s);
            sec
        })
        .collect()
}

fn ps2_disc() -> Vec<u8> {
    iso9660(&[("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SLUS_203.70;1\nVER = 1.00\nVMODE = NTSC\n")])
}

#[test]
fn a_ps2_game_is_identified_from_its_raw_bin_and_from_its_cue_sheet() {
    let t = tempfile::tempdir().unwrap();
    for (name, bytes) in [("cooked.bin", ps2_disc()), ("mode2.bin", raw_cd(&ps2_disc(), 2)), ("mode1.bin", raw_cd(&ps2_disc(), 1))] {
        std::fs::write(t.path().join(name), bytes).unwrap();
        let id = unit::identify(&t.path().join(name), "ps2");
        assert_eq!((id.title_id.as_str(), id.save_id.as_str()), ("SLUS-20370", "BASLUS-20370"), "{name}");
    }
    std::fs::write(t.path().join("mode2.cue"), "FILE \"mode2.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n").unwrap();
    let id = unit::identify(&t.path().join("mode2.cue"), "ps2");
    assert_eq!(id.save_id, "BASLUS-20370");
}

#[test]
fn launching_and_identifying_a_cue_sheet_use_the_same_data_track() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("Game (Track 1).bin"), vec![0u8; 2352 * 40]).unwrap(); // audio: no filesystem
    std::fs::write(t.path().join("Game (Track 2).bin"), raw_cd(&ps2_disc(), 2)).unwrap();
    let sheet = t.path().join("Game.cue");
    std::fs::write(
        &sheet,
        "FILE \"Game (Track 1).bin\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\nFILE \"Game (Track 2).bin\" BINARY\n  TRACK 02 MODE2/2352\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    let launched = unit::resolve_cue_sheet(&sheet);
    assert_eq!(launched, t.path().join("Game (Track 2).bin"));
    let from_sheet = unit::identify(&sheet, "ps2");
    let from_launched = unit::identify(&launched, "ps2");
    assert_eq!(from_sheet.save_id, "BASLUS-20370", "{from_sheet:?}");
    assert_eq!(from_sheet.save_id, from_launched.save_id);
}

const FEATURE_RTC: u32 = 1 << 0;
const FEATURE_GBA_SRAM: u32 = 1 << 2;
const GBA_SRAM_LEN: usize = 32 * 1024;
const GBA_PADDED_LEN: usize = 128 * 1024;
const VBA_NEXT_LEN: usize = 0x22000;

fn gba_identity(features: u32) -> Identity {
    Identity { platform: "gba".into(), features, ..Default::default() }
}

fn sram_chip() -> Vec<u8> {
    (0..GBA_SRAM_LEN).map(|i| (i % 251) as u8).collect()
}

fn padded(bytes: &[u8], len: usize, fill: u8) -> Vec<u8> {
    let mut v = bytes.to_vec();
    v.resize(len, fill);
    v
}

#[test]
fn a_gba_save_travels_as_just_the_save_chip_whichever_core_wrote_it() {
    let chip = sram_chip();
    for (layout, file) in [
        ("gpsp", padded(&chip, GBA_PADDED_LEN, 0xFF)),
        ("vba_next", padded(&chip, VBA_NEXT_LEN, 0xFF)),
        ("mgba", chip.clone()),
        ("vbam", chip.clone()),
    ] {
        let t = tempfile::tempdir().unwrap();
        write(t.path(), "Game.srm", &file);
        let u = unit::collect(&route(layout, "gba", t.path()), &gba_identity(FEATURE_GBA_SRAM), "Game.gba", None)
            .unwrap_or_else(|e| panic!("{layout}: {e}"))
            .unwrap_or_else(|| panic!("{layout}: no save found"));
        assert_eq!(u.shape, Shape::Single, "{layout}");
        assert_eq!(u.data, chip, "{layout}: the chip, not the file around it");
        assert_eq!(u.identity_hash, saves::md5_bytes(&chip), "{layout}");
        assert_eq!(u.extension(), "srm", "{layout}");
    }
}

#[test]
fn a_gba_save_restores_in_the_form_of_the_core_that_reads_it() {
    let chip = sram_chip();
    let id = gba_identity(FEATURE_GBA_SRAM);
    let src = tempfile::tempdir().unwrap();
    write(src.path(), "Game.srm", &padded(&chip, GBA_PADDED_LEN, 0xFF));
    let from = unit::collect(&route("gpsp", "gba", src.path()), &id, "Game.gba", None).unwrap().unwrap();

    for (layout, len) in [("gpsp", GBA_PADDED_LEN), ("vba_next", VBA_NEXT_LEN), ("mgba", GBA_SRAM_LEN), ("vbam", GBA_SRAM_LEN)] {
        let dst = tempfile::tempdir().unwrap();
        let r = route(layout, "gba", dst.path());
        unit::restore(&r, &id, "Game.gba", &from.data, None, None).unwrap_or_else(|e| panic!("{layout}: {e}"));

        let written = std::fs::read(dst.path().join("Game.srm")).unwrap();
        assert_eq!(written.len(), len, "{layout}: the length this core's file has");
        assert_eq!(&written[..GBA_SRAM_LEN], &chip[..], "{layout}");
        assert!(written[GBA_SRAM_LEN..].iter().all(|b| *b == 0xFF), "{layout}: whatever follows the chip is 0xFF");

        let back = unit::collect(&r, &id, "Game.gba", None).unwrap().unwrap();
        assert_eq!(back.identity_hash, from.identity_hash, "{layout}: the same save after the round trip");
    }
}

#[test]
fn a_gba_save_pushed_as_a_plain_file_before_sigil_still_restores() {
    let chip = sram_chip();
    let id = gba_identity(FEATURE_GBA_SRAM);
    for (made_by, plain) in [("gpsp", padded(&chip, GBA_PADDED_LEN, 0xFF)), ("vba_next", padded(&chip, VBA_NEXT_LEN, 0xFF)), ("mgba", chip.clone())] {
        let dst = tempfile::tempdir().unwrap();
        let r = route("vba_next", "gba", dst.path());
        unit::restore(&r, &id, "Game.gba", &plain, None, None).unwrap_or_else(|e| panic!("from {made_by}: {e}"));

        let written = std::fs::read(dst.path().join("Game.srm")).unwrap();
        assert_eq!(written.len(), VBA_NEXT_LEN, "from {made_by}");
        assert_eq!(&written[..GBA_SRAM_LEN], &chip[..], "from {made_by}");
        let back = unit::collect(&r, &id, "Game.gba", None).unwrap().unwrap();
        assert_eq!(back.data, chip, "from {made_by}");
    }
}

#[test]
fn a_ticking_gba_clock_is_not_a_new_save() {
    let chip = sram_chip();
    let id = gba_identity(FEATURE_GBA_SRAM | FEATURE_RTC);
    let file_at = |tick: u8| {
        let mut f = padded(&chip, GBA_PADDED_LEN, 0xFF);
        f[GBA_SRAM_LEN..GBA_SRAM_LEN + 16].copy_from_slice(&[tick; 16]);
        f
    };
    let t = tempfile::tempdir().unwrap();
    let r = route("mgba", "gba", t.path());

    write(t.path(), "Game.srm", &file_at(1));
    let first = unit::collect(&r, &id, "Game.gba", None).unwrap().unwrap();
    assert_eq!(first.shape, Shape::Multi, "a clock cart's unit is a zip of the chip and the clock");
    let mut names = entries(&first);
    names.sort();
    assert_eq!(names, ["clock.rtc", "save.sram"]);
    assert_eq!(first.extension(), "zip");

    write(t.path(), "Game.srm", &file_at(2));
    let second = unit::collect(&r, &id, "Game.gba", Some(&first.state)).unwrap().unwrap();
    assert_eq!(second.identity_hash, first.identity_hash, "the identity covers the chip only");
    assert_ne!(second.content_hash, first.content_hash, "the bytes did differ");
    assert!(!second.changed, "a clock that ticked is not a change Sigil reports");
}

#[test]
fn an_empty_folder_inside_a_3ds_save_travels_with_it() {
    let ghost = "sdmc/Nintendo 3DS/00000000000000000000000000000000/00000000000000000000000000000000/title/00040000/0017c400/data/00000001/ghost";
    let id = Identity { platform: "3ds".into(), title_id: "000400000017C400".into(), save_id: "00040000/0017c400".into(), ..Default::default() };
    let src = tempfile::tempdir().unwrap();
    azahar_sdmc(src.path());
    std::fs::create_dir_all(src.path().join(ghost)).unwrap();

    let u = unit::collect(&route("azahar", "3ds", src.path()), &id, "g.3ds", None).unwrap().unwrap();
    assert!(zip_entries(&u.data).iter().any(|n| n.ends_with("ghost/")), "{:?}", zip_entries(&u.data));

    let dst = tempfile::tempdir().unwrap();
    let there = route("azahar", "3ds", dst.path());
    let restored = unit::restore(&there, &id, "g.3ds", &u.data, None, None).unwrap();
    assert!(dst.path().join(ghost).is_dir());
    let back = unit::collect(&there, &id, "g.3ds", Some(&restored.state)).unwrap().unwrap();
    assert_eq!(back.identity_hash, u.identity_hash);
    assert!(!back.changed);

    std::fs::remove_dir(dst.path().join(ghost)).unwrap();
    unit::restore(&there, &id, "g.3ds", &u.data, None, None).unwrap();
    assert!(dst.path().join(ghost).is_dir(), "made again even though every file already matches");
}

#[test]
fn a_3ds_save_on_a_custom_sd_card_is_collected_from_and_restored_to_that_folder() {
    let id = Identity { platform: "3ds".into(), title_id: "000400000017C400".into(), save_id: "00040000/0017c400".into(), ..Default::default() };
    let usual = tempfile::tempdir().unwrap();
    azahar_sdmc(usual.path());
    let expected = unit::collect(&route("azahar", "3ds", usual.path()), &id, "g.3ds", None).unwrap().unwrap();

    let t = tempfile::tempdir().unwrap();
    let (data, card) = (t.path().join("azahar-emu"), t.path().join("elsewhere"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&card).unwrap();
    let moved = Route { sd_card: Some(card.clone()), ..route("azahar", "3ds", &data) };
    let restored = unit::restore(&moved, &id, "g.3ds", &expected.data, None, None).unwrap();
    assert!(card.join("Nintendo 3DS").is_dir(), "the card folder stands in for sdmc/");
    assert!(!data.join("sdmc").exists(), "nothing is written to the folder Azahar isn't using");

    let back = unit::collect(&moved, &id, "g.3ds", Some(&restored.state)).unwrap().unwrap();
    assert_eq!(back.content_hash, expected.content_hash);
    assert!(unit::newest_mtime(&moved, &id, "g.3ds").is_some());
    assert_ne!(moved.state_key(), route("azahar", "3ds", &data).state_key());
}
