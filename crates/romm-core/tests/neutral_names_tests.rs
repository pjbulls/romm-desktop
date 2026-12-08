//! Does what this app pushes as a neutral unit pass RomM's `check_neutral_unit`?
//!
//! RomM looks at the names in a neutral unit when a push carries one (see `romm_core::neutral`), and until this
//! was checked a Game Boy cart without a clock (`Game.srm`) and a Dreamcast VMU (`Some Game.bin`) were both
//! refused by every RomM 5.5 up to beta.1, which has had that rule since save channels.
//!
//! RomM's rules have two versions (see `romm_core::neutral::Rules`), each with cases recorded from RomM's own
//! code by `tools/romm_neutral_oracle.py --generate` (the commands are in its docstring):
//! `romm_neutral_cases_beta1.json` from the 5.5.0-beta.1 tag, `romm_neutral_cases_beta2.json` from 5.5.0-beta.2.
//! When RomM changes the rules again, regenerate against the newest tag: a test here fails where the port no
//! longer agrees.

mod common;

use common::*;
use romm_core::neutral::{check, check_under, upload_name, Refusal, Rules};
use romm_core::unit::{self, Identity, Route, Shape};

// ---- the port against RomM ------------------------------------------------------------------------------

fn kind(r: &Result<(), Refusal>) -> &'static str {
    match r {
        Ok(()) => "ok",
        Err(Refusal::NoForm(_)) => "noform",
        Err(Refusal::Stray { .. }) => "stray",
        Err(Refusal::NoSave(_)) => "nosave",
        Err(Refusal::NotSingle) => "single",
    }
}

/// The recorded cases `json` held against the port under `rules`: how many there are, and each that differs.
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
    // The rules of beta.2 and later: beta.3 and master record the same cases.
    assert_replays(Rules::Current, include_str!("fixtures/romm_neutral_cases_beta2.json"));
}

#[test]
fn the_port_answers_as_romm_5_5_0_beta_1_did_for_every_recorded_case() {
    // The rules of alpha.2 to beta.1, which are all the same.
    assert_replays(Rules::Beta1, include_str!("fixtures/romm_neutral_cases_beta1.json"));
}

#[test]
fn the_two_sets_of_rules_differ_only_where_romm_changed_them() {
    // RomM's PR #5643: a cart's single-file unit may be `<stem>.srm`, on these platforms and no others.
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
        // The pattern is `[^/]+\.srm`, and only for a SINGLE unit: a zip's entries are not named like this.
        for name in [".srm", "dir/Game.srm", "Game.SRM", "Game.sav", "Game.srm.bak"] {
            assert!(check(p, Shape::Single, &[name]).is_err(), "{p}: {name}");
        }
        assert!(check(p, Shape::Multi, &["Game.srm"]).is_err(), "{p}: a MULTI unit's entries are not stem names");
        assert!(check(p, Shape::Single, &["Game.srm", "save.sram"]).is_err(), "{p}: a SINGLE unit holds exactly one member");
    }
    // Where the form has no such pattern it is still refused: nothing but the form's own names.
    for p in ["nes", "snes", "n64", "jaguar", "wonderswan", "saturn", "dc"] {
        assert!(check(p, Shape::Single, &["Game.srm"]).is_err(), "{p}");
    }
}

#[test]
fn a_refusal_reads_as_romms_does() {
    // `Game.srm` was refused for a Game Boy until RomM took `<stem>.srm` for a single file; `Game.sav` still is.
    let e = check_under(Rules::Beta1, "gb", Shape::Single, &["Game.srm"]).unwrap_err();
    assert_eq!(e.to_string(), "Game.srm isn't a neutral member name for gb");
    assert_eq!(check("gb", Shape::Single, &["Game.sav"]).unwrap_err().to_string(), "Game.sav isn't a neutral member name for gb");
    assert_eq!(check("gb", Shape::Multi, &["clock.rtc"]).unwrap_err().to_string(), "the unit holds no save for gb");
    assert_eq!(check("fds", Shape::Single, &["save.sram"]).unwrap_err().to_string(), "fds has no neutral form yet; push it as native");
}

// ---- what a unit is pushed under ------------------------------------------------------------------------

#[test]
fn a_single_file_unit_is_pushed_under_a_name_romm_takes() {
    // (platform, shape, Sigil's artifact, the name this app used to send)
    let up = |p, s, a, g| upload_name(p, s, a, g);
    // A cart's raw save is called after the game by Sigil; RomM wants the member.
    assert_eq!(up("gb", Shape::Single, "Game.srm", "Game.srm"), "save.sram");
    assert_eq!(up("gbc", Shape::Single, "Pokemon Crystal.srm", "Pokemon Crystal.srm"), "save.sram");
    // 5.5.0-beta.2 and later take `<stem>.srm` for these too, but earlier 5.5s don't: the member name goes up on
    // every platform that has the pattern, because every 5.5 takes it.
    for (p, member) in [("gba", "save.sram"), ("genesis", "save.sram"), ("sms", "save.sram"), ("gamegear", "save.sram"), ("sega32", "save.sram"), ("nds", "save.raw")] {
        assert_eq!(up(p, Shape::Single, "Game.srm", "Game.srm"), member, "{p}");
    }
    // A card's artifact is already the member's name, which is also what Argosy sends.
    assert_eq!(up("dc", Shape::Single, "vmu_A1.bin", "Some Game.bin"), "vmu_A1.bin");
    assert_eq!(up("saturn", Shape::Single, "backup.ram", "Panzer.ram"), "backup.ram");
    assert_eq!(up("segacd", Shape::Single, "cart.ram", "Lunar.ram"), "cart.ram");
    // An archive is judged by its entries, so its name stays what it was.
    assert_eq!(up("gb", Shape::Multi, "Game.zip", "Game.zip"), "Game.zip");
    assert_eq!(up("n64", Shape::Multi, "Game.zip", "Mario.zip"), "Mario.zip");
    // Nothing to say it should be otherwise: the old name, and RomM has its say.
    assert_eq!(up("n64", Shape::Single, "Game.bin", "Mario.bin"), "Mario.bin");
    assert_eq!(up("dc", Shape::Single, "Game.bin", "Some Game.bin"), "Some Game.bin");
    // A platform RomM doesn't check keeps the name it always had.
    assert_eq!(up("psx", Shape::Single, "Game.mcr", "Game.mcr"), "Game.mcr");
    assert_eq!(up("psx", Shape::Single, "slot0.mcr", "Crash.mcr"), "Crash.mcr");
}

#[test]
fn every_name_chosen_for_a_single_file_unit_passes_romms_check_where_one_can_be() {
    for (platform, artifact) in [("gb", "Game.srm"), ("gbc", "Game.srm"), ("gba", "Game.srm"), ("nes", "Game.srm"), ("nds", "Game.sav"), ("dc", "vmu_A1.bin"), ("saturn", "backup.ram")] {
        let name = upload_name(platform, Shape::Single, artifact, "Game.xyz");
        assert_eq!(check(platform, Shape::Single, &[&name]), Ok(()), "{platform}: {name}");
        // And under the earlier rules, which a server up to beta.1 still has.
        assert_eq!(check_under(Rules::Beta1, platform, Shape::Single, &[&name]), Ok(()), "{platform}: {name} (5.5.0-beta.1)");
    }
}

// ---- what Sigil really builds, through the same rule ---------------------------------------------------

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

/// What RomM is shown of a unit that is pushed: a zip's entries, or the upload's own file name.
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
        // And the name it was sent under before is what a RomM up to beta.1 refuses (beta.2 and later take a
        // `<stem>.srm` since #5643, which is why `upload_name` goes on sending the member's name).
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

    // RomM's slug for a Dreamcast is `dc`; Sigil's is `dreamcast`.
    let members = members_romm_sees("dc", &u, "Some Game.bin");
    assert_eq!(members, ["vmu_A1.bin"]);
    assert_eq!(check("dc", u.shape, &[members[0].as_str()]), Ok(()));
    assert!(check("dc", u.shape, &["Some Game.bin"]).is_err(), "what this app used to send");
}

// ---- N64: always an archive, with the names of its regions --------------------------------------------

#[test]
fn an_n64_unit_holds_only_the_names_romm_allows() {
    // mupen64plus_next keeps EEPROM, four controller paks, SRAM and flash in one file of this size.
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

// ---- a tripwire on the vendored Sigil ----------------------------------------------------------------

#[test]
fn the_vendored_sigil_still_spells_every_name_romm_allows_for_a_platform_this_app_routes() {
    // Not a proof, which the tests above are for Game Boy, N64 and Dreamcast, but what trips first when a Sigil
    // bump renames a member that those have no fixture for (Sega CD and Saturn backup RAM).
    let src = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../sigil-sys/vendor/argosy-sigil/src"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "c"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    // (RomM's slug, a unit it takes made of these names, the literals Sigil must still spell). A Dreamcast's
    // names are built from `vmu_%c%d.bin`, so only the start of the literal is there.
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
