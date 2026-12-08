mod common;

use common::*;
use romm_core::neutral::{check, check_under, upload_name, Refusal, Rules};
use romm_core::unit::{self, Identity, Route, Shape};

fn kind(r: &Result<(), Refusal>) -> &'static str {
    match r {
        Ok(()) => "ok",
        Err(Refusal::NoForm(_)) => "noform",
        Err(Refusal::Stray { .. }) => "stray",
        Err(Refusal::NoSave(_)) => "nosave",
        Err(Refusal::NotSingle) => "single",
    }
}

fn replay(rules: Rules, json: &str) -> (usize, Vec<String>) {
    let cases: Vec<(String, String, Vec<String>, String)> = serde_json::from_str(json).unwrap();
    let mut wrong = vec![];
    for (platform, shape, members, expected) in &cases {
        let shape = match shape.as_str() {
            "SINGLE" => Shape::Single,
            "MULTI" => Shape::Multi,
            other => panic!("{other}"),
        };
        let members: Vec<&str> = members.iter().map(String::as_str).collect();
        let got = check_under(rules, platform, shape, &members);
        if kind(&got) != expected {
            wrong.push(format!("{platform} {shape:?} {members:?}: RomM says {expected}, the port {got:?}"));
        }
    }
    (cases.len(), wrong)
}

fn assert_replays(rules: Rules, json: &str) {
    let (total, wrong) = replay(rules, json);
    assert!(total > 1000, "{total}");
    assert!(wrong.is_empty(), "{} of {} cases differ:\n{}", wrong.len(), total, wrong.iter().take(15).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn the_port_answers_as_romm_5_5_0_beta_2_does_for_every_recorded_case() {
    assert_replays(Rules::Current, include_str!("fixtures/romm_neutral_cases_beta2.json"));
}

#[test]
fn the_port_answers_as_romm_5_5_0_beta_1_did_for_every_recorded_case() {
    assert_replays(Rules::Beta1, include_str!("fixtures/romm_neutral_cases_beta1.json"));
}

#[test]
fn the_two_sets_of_rules_differ_only_where_romm_changed_them() {
    let (_, current_vs_beta1) = replay(Rules::Current, include_str!("fixtures/romm_neutral_cases_beta1.json"));
    let platforms: std::collections::BTreeSet<&str> = current_vs_beta1.iter().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(platforms.into_iter().collect::<Vec<_>>(), ["gamegear", "gb", "gba", "gbc", "genesis", "nds", "sega32", "sms"]);
    assert_eq!(current_vs_beta1.len(), 16, "two names on each: {current_vs_beta1:?}");
    assert!(current_vs_beta1.iter().all(|l| l.contains("Single") && l.contains("says stray")), "{current_vs_beta1:?}");
}

#[test]
fn a_stem_srm_is_a_single_unit_where_the_form_has_the_pattern_under_current_rules_only() {
    for p in ["gb", "gbc", "gba", "genesis", "sms", "gamegear", "sega32", "nds"] {
        for name in ["Game.srm", "My Game.srm"] {
            assert_eq!(check(p, Shape::Single, &[name]), Ok(()), "{p}: {name}");
            assert!(check_under(Rules::Beta1, p, Shape::Single, &[name]).is_err(), "{p}: {name} was refused before");
        }
        for name in [".srm", "dir/Game.srm", "Game.SRM", "Game.sav", "Game.srm.bak"] {
            assert!(check(p, Shape::Single, &[name]).is_err(), "{p}: {name}");
        }
        assert!(check(p, Shape::Multi, &["Game.srm"]).is_err(), "{p}: a MULTI unit's entries are not stem names");
        assert!(check(p, Shape::Single, &["Game.srm", "save.sram"]).is_err(), "{p}: a SINGLE unit holds exactly one member");
    }
    for p in ["nes", "snes", "n64", "jaguar", "wonderswan", "saturn", "dc"] {
        assert!(check(p, Shape::Single, &["Game.srm"]).is_err(), "{p}");
    }
}

#[test]
fn a_refusal_reads_as_romms_does() {
    let e = check_under(Rules::Beta1, "gb", Shape::Single, &["Game.srm"]).unwrap_err();
    assert_eq!(e.to_string(), "Game.srm isn't a neutral member name for gb");
    assert_eq!(check("gb", Shape::Single, &["Game.sav"]).unwrap_err().to_string(), "Game.sav isn't a neutral member name for gb");
    assert_eq!(check("gb", Shape::Multi, &["clock.rtc"]).unwrap_err().to_string(), "the unit holds no save for gb");
    assert_eq!(check("fds", Shape::Single, &["save.sram"]).unwrap_err().to_string(), "fds has no neutral form yet; push it as native");
}

#[test]
fn a_single_file_unit_is_pushed_under_a_name_romm_takes() {
    let up = |p, s, a, g| upload_name(p, s, a, g);
    assert_eq!(up("gb", Shape::Single, "Game.srm", "Game.srm"), "save.sram");
    assert_eq!(up("gbc", Shape::Single, "Pokemon Crystal.srm", "Pokemon Crystal.srm"), "save.sram");
    for (p, member) in [("gba", "save.sram"), ("genesis", "save.sram"), ("sms", "save.sram"), ("gamegear", "save.sram"), ("sega32", "save.sram"), ("nds", "save.raw")] {
        assert_eq!(up(p, Shape::Single, "Game.srm", "Game.srm"), member, "{p}");
    }
    assert_eq!(up("dc", Shape::Single, "vmu_A1.bin", "Some Game.bin"), "vmu_A1.bin");
    assert_eq!(up("saturn", Shape::Single, "backup.ram", "Panzer.ram"), "backup.ram");
    assert_eq!(up("segacd", Shape::Single, "cart.ram", "Lunar.ram"), "cart.ram");
    assert_eq!(up("gb", Shape::Multi, "Game.zip", "Game.zip"), "Game.zip");
    assert_eq!(up("n64", Shape::Multi, "Game.zip", "Mario.zip"), "Mario.zip");
    assert_eq!(up("n64", Shape::Single, "Game.bin", "Mario.bin"), "Mario.bin");
    assert_eq!(up("dc", Shape::Single, "Game.bin", "Some Game.bin"), "Some Game.bin");
    assert_eq!(up("psx", Shape::Single, "Game.mcr", "Game.mcr"), "Game.mcr");
    assert_eq!(up("psx", Shape::Single, "slot0.mcr", "Crash.mcr"), "Crash.mcr");
}

#[test]
fn every_name_chosen_for_a_single_file_unit_passes_romms_check_where_one_can_be() {
    for (platform, artifact) in [("gb", "Game.srm"), ("gbc", "Game.srm"), ("gba", "Game.srm"), ("nes", "Game.srm"), ("nds", "Game.sav"), ("dc", "vmu_A1.bin"), ("saturn", "backup.ram")] {
        let name = upload_name(platform, Shape::Single, artifact, "Game.xyz");
        assert_eq!(check(platform, Shape::Single, &[&name]), Ok(()), "{platform}: {name}");
        assert_eq!(check_under(Rules::Beta1, platform, Shape::Single, &[&name]), Ok(()), "{platform}: {name} (5.5.0-beta.1)");
    }
}

fn gb_rom(path: &std::path::Path, cart_type: u8) {
    let mut rom = vec![0u8; 0x8000];
    rom[0x134..0x13C].copy_from_slice(b"NAMES___");
    rom[0x147] = cart_type;
    rom[0x149] = 0x03;
    let mut x = 0u8;
    for b in &rom[0x134..=0x14C] {
        x = x.wrapping_sub(*b).wrapping_sub(1);
    }
    rom[0x14D] = x;
    std::fs::write(path, rom).unwrap();
}

fn members_romm_sees(platform_slug: &str, u: &unit::Unit, game_named: &str) -> Vec<String> {
    if u.data.starts_with(b"PK") {
        zip_entries(&u.data)
    } else {
        vec![upload_name(platform_slug, u.shape, &u.artifact, game_named)]
    }
}

#[test]
fn a_game_boy_cart_with_and_without_a_clock_is_taken_by_romm() {
    for (label, slug, cart, clock) in [("gb, no clock", "gb", 0x03u8, false), ("gb, clock", "gb", 0x10, true), ("gbc, clock", "gbc", 0x10, true), ("gbc, no clock", "gbc", 0x03, false)] {
        let t = tempfile::tempdir().unwrap();
        let rom = t.path().join(format!("Game.{slug}"));
        gb_rom(&rom, cart);
        let saves = t.path().join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("Game.srm"), vec![5u8; 0x8000]).unwrap();
        if clock {
            std::fs::write(saves.join("Game.rtc"), [3u8; 48]).unwrap();
        }
        let id = unit::identify(&rom, slug);
        let route = Route { layout: "gambatte".into(), platform: slug.into(), root: saves, options: vec![] };
        let u = unit::collect(&route, &id, &format!("Game.{slug}"), None).unwrap().expect(label);

        assert_eq!(u.shape, if clock { Shape::Multi } else { Shape::Single }, "{label}");
        let members = members_romm_sees(slug, &u, &format!("Game.{}", u.extension()));
        let refs: Vec<&str> = members.iter().map(String::as_str).collect();
        assert_eq!(check(slug, u.shape, &refs), Ok(()), "{label}: RomM would be shown {members:?}");
        if !clock {
            let before = [format!("Game.{}", u.extension())];
            assert!(check_under(Rules::Beta1, slug, u.shape, &[before[0].as_str()]).is_err(), "{label}: {before:?}");
        }
    }
}

#[test]
fn a_dreamcast_vmu_save_is_taken_by_romm() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "vmu_save_A1.bin", &vmu_with_both());
    let id = Identity { platform: "dreamcast".into(), ..Default::default() };
    let r = Route { layout: "flycast".into(), platform: "dreamcast".into(), root: t.path().to_path_buf(), options: vec![] };
    let u = unit::collect_claiming(&r, &id, "Some Game.gdi", None, &["MYGAME_SAV".to_string()]).unwrap().unit.expect("the claimed save");

    let members = members_romm_sees("dc", &u, "Some Game.bin");
    assert_eq!(members, ["vmu_A1.bin"]);
    assert_eq!(check("dc", u.shape, &[members[0].as_str()]), Ok(()));
    assert!(check("dc", u.shape, &["Some Game.bin"]).is_err(), "what this app used to send");
}

#[test]
fn an_n64_unit_holds_only_the_names_romm_allows() {
    const SIZE: usize = 2048 + 4 * 32768 + 32768 + 131072;
    let t = tempfile::tempdir().unwrap();
    let saves = t.path().join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let mut file = vec![0u8; SIZE];
    file[..2048].fill(7); // an EEPROM game
    std::fs::write(saves.join("Game.srm"), &file).unwrap();
    let id = Identity { platform: "n64".into(), ..Default::default() };
    let route = Route { layout: "mupen64plus_next".into(), platform: "n64".into(), root: saves, options: vec![] };
    let Some(u) = unit::collect(&route, &id, "Game.z64", None).unwrap() else { panic!("no N64 unit from a save with an EEPROM's worth of data") };

    let members = members_romm_sees("n64", &u, "Game.zip");
    assert_eq!(members, ["eeprom"], "only the region that holds data");
    assert_eq!(check("n64", u.shape, &[members[0].as_str()]), Ok(()));
}

#[test]
fn the_vendored_sigil_still_spells_every_name_romm_allows_for_a_platform_this_app_routes() {
    let src = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../sigil-sys/vendor/argosy-sigil/src"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "c"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let routed: &[(&str, &[&str], &[&str])] = &[
        ("gb", &["save.sram", "clock.rtc"], &["\"save.sram\"", "\"clock.rtc\""]),
        ("n64", &["eeprom", "pak1", "pak2", "pak3", "pak4", "sram", "flash"], &["\"eeprom\"", "\"pak1\"", "\"sram\"", "\"flash\""]),
        ("saturn", &["backup.ram", "cart.ram"], &["\"backup.ram\"", "\"cart.ram\""]),
        ("segacd", &["backup.ram", "cart.ram"], &["\"backup.ram\"", "\"cart.ram\""]),
        ("dc", &["vmu_A1.bin"], &["\"vmu_"]),
    ];
    for (slug, takes, literals) in routed {
        assert_eq!(check(slug, Shape::Multi, takes), Ok(()), "{slug}: RomM no longer takes the names this test expects Sigil to use");
        for lit in *literals {
            assert!(src.contains(lit), "{slug}: Sigil no longer spells {lit}, which RomM expects in a unit's names");
        }
    }
}
