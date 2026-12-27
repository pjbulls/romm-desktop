mod common;

use std::path::{Path, PathBuf};

use common::*;
use romm_core::profiles;
use romm_core::route::{self, Kind};
use romm_core::state::LocalRom;
use romm_core::sync::EmuEnv;
use romm_core::unit::{self, Identity, Route};

const TITLE: &str = "0100000000010000";
const PROFILES_DAT: &str = "nand/system/save/8000000000000010/su/avators/profiles.dat";
const INDEX: &str = "bis/system/save/8000000000000000/0/imkvdb.arc";

fn env(id: &str, root: &Path) -> EmuEnv {
    EmuEnv { profile: profiles::get(id).unwrap(), data_root: root.to_path_buf(), retroarch: None, core: None, xdg_config: None }
}

fn rom() -> LocalRom {
    LocalRom {
        rom_id: 7,
        platform_slug: "switch".into(),
        stem: format!("Odyssey [{TITLE}]"),
        launch_path: PathBuf::from(format!("/roms/Odyssey [{TITLE}].nsp")),
        ..Default::default()
    }
}

fn identity(dir: &Path) -> Identity {
    let file = dir.join(format!("Odyssey [{TITLE}].nsp"));
    std::fs::write(&file, b"not a real package").unwrap();
    unit::identify(&file, "switch")
}

fn route_of(env: &EmuEnv, id: &Identity) -> Route {
    match route::plan(env, &rom(), id).expect("a Switch save plan").kind {
        Kind::Unit(route) => route,
        other => panic!("unexpected plan {other:?}"),
    }
}

/// Eden's user list: a 0x10 byte header, then 0xC8 bytes per user starting with its id.
fn profiles_dat(users: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; 0x10 + 8 * 0xC8];
    for (i, seed) in users.iter().enumerate() {
        let at = 0x10 + i * 0xC8;
        for k in 0..16 {
            data[at + k] = seed + k as u8;
        }
    }
    data
}

/// The folder Eden names after the user `profiles_dat` wrote for `seed`.
fn user_folder(seed: u8) -> String {
    (0..16).rev().map(|k| format!("{:02X}", seed + k)).collect()
}

fn eden_save(user: u8) -> String {
    format!("nand/user/save/0000000000000000/{}/{TITLE}/save.bin", user_folder(user))
}

fn files(u: &unit::Unit) -> Vec<String> {
    zip_entries(&u.data).into_iter().filter(|n| !n.ends_with('/')).collect()
}

#[test]
fn a_title_id_in_the_file_name_identifies_a_switch_game() {
    let t = tempfile::tempdir().unwrap();
    let id = identity(t.path());
    assert_eq!(id.title_id, TITLE);
    assert!(id.has_id());
}

#[test]
fn an_eden_save_travels_to_another_install_under_that_installs_user() {
    let games = tempfile::tempdir().unwrap();
    let id = identity(games.path());

    let from = tempfile::tempdir().unwrap();
    write(from.path(), PROFILES_DAT, &profiles_dat(&[0x10]));
    write(from.path(), &eden_save(0x10), b"mine");
    let u = unit::collect(&route_of(&env("eden", from.path()), &id), &id, "Odyssey.nsp", None).unwrap().expect("a save");
    assert_eq!(files(&u), [format!("{TITLE}/save.bin")]);

    let to = tempfile::tempdir().unwrap();
    write(to.path(), PROFILES_DAT, &profiles_dat(&[0x40]));
    let route = route_of(&env("eden", to.path()), &id);
    unit::restore(&route, &id, "Odyssey.nsp", &u.data, None, None).unwrap();
    assert_eq!(std::fs::read(to.path().join(eden_save(0x40))).unwrap(), b"mine");
}

#[test]
fn eden_saves_follow_its_custom_folders_and_the_user_it_plays_as() {
    let games = tempfile::tempdir().unwrap();
    let id = identity(games.path());

    let data = tempfile::tempdir().unwrap();
    let nand = tempfile::tempdir().unwrap();
    let saves = tempfile::tempdir().unwrap();
    let ini = format!(
        "[Data%20Storage]\nnand_directory={}\nsave_directory={}\n\n[System]\ncurrent_user\\default=false\ncurrent_user=1\n",
        nand.path().display().to_string().replace('\\', "/"),
        saves.path().display().to_string().replace('\\', "/"),
    );
    write(data.path(), "config/qt-config.ini", ini.as_bytes());
    write(nand.path(), "system/save/8000000000000010/su/avators/profiles.dat", &profiles_dat(&[0x10, 0x40]));
    let save_of = |user: u8| format!("user/save/0000000000000000/{}/{TITLE}/save.bin", user_folder(user));
    write(saves.path(), &save_of(0x10), b"someone else");
    write(saves.path(), &save_of(0x40), b"mine");

    let route = route_of(&env("eden", data.path()), &id);
    let u = unit::collect(&route, &id, "Odyssey.nsp", None).unwrap().expect("a save");
    assert_eq!(u.content_hash, unit::content_hash(&u.data));
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&u.data)).unwrap();
    let got = std::io::read_to_string(zip.by_name(&format!("{TITLE}/save.bin")).unwrap()).unwrap();
    assert_eq!(got, "mine");

    write(saves.path(), &save_of(0x40), b"newer");
    unit::restore(&route, &id, "Odyssey.nsp", &u.data, None, None).unwrap();
    assert_eq!(std::fs::read(saves.path().join(save_of(0x40))).unwrap(), b"mine");
    assert_eq!(std::fs::read(saves.path().join(save_of(0x10))).unwrap(), b"someone else");
    assert!(!data.path().join("nand").exists(), "nothing is written to the folder Eden isn't using");
}

#[test]
fn a_save_goes_from_eden_to_ryubing_and_back_out_unchanged() {
    let games = tempfile::tempdir().unwrap();
    let id = identity(games.path());

    let eden = tempfile::tempdir().unwrap();
    write(eden.path(), PROFILES_DAT, &profiles_dat(&[0x10]));
    write(eden.path(), &eden_save(0x10), b"mine");
    let from = unit::collect(&route_of(&env("eden", eden.path()), &id), &id, "Odyssey.nsp", None).unwrap().unwrap();

    let ryubing = tempfile::tempdir().unwrap();
    let user = "00000000000000010000000000000000";
    write(
        ryubing.path(),
        "system/Profiles.json",
        format!(r#"{{"profiles":[{{"user_id":"{user}","name":"RyuPlayer"}}],"last_opened":"{user}"}}"#).as_bytes(),
    );
    // an index holding no saves yet: the game has never been run here
    write(ryubing.path(), INDEX, b"IMKV\0\0\0\0\0\0\0\0");

    let route = route_of(&env("ryujinx", ryubing.path()), &id);
    unit::restore(&route, &id, "Odyssey.nsp", &from.data, None, None).unwrap();
    assert_eq!(std::fs::read(ryubing.path().join("bis/user/save/0000000000000001/0/save.bin")).unwrap(), b"mine");

    let back = unit::collect(&route, &id, "Odyssey.nsp", None).unwrap().expect("a save");
    assert_eq!(files(&back), files(&from));
    assert_eq!(back.content_hash, from.content_hash);
}

#[test]
fn a_save_is_not_written_into_an_emulator_that_has_nowhere_to_put_it() {
    let games = tempfile::tempdir().unwrap();
    let id = identity(games.path());

    let from = tempfile::tempdir().unwrap();
    write(from.path(), PROFILES_DAT, &profiles_dat(&[0x10]));
    write(from.path(), &eden_save(0x10), b"mine");
    let u = unit::collect(&route_of(&env("eden", from.path()), &id), &id, "Odyssey.nsp", None).unwrap().unwrap();

    // Eden with no user yet, and Ryubing with no save index
    for emulator in ["eden", "ryujinx"] {
        let empty = tempfile::tempdir().unwrap();
        let err = unit::restore(&route_of(&env(emulator, empty.path()), &id), &id, "Odyssey.nsp", &u.data, None, None).unwrap_err();
        assert_eq!(err.kind, unit::ErrorKind::NoTarget, "{emulator}: {err}");
        assert!(std::fs::read_dir(empty.path()).unwrap().next().is_none(), "{emulator} was written to");
    }
}

#[test]
fn prod_keys_are_looked_for_where_each_switch_emulator_keeps_them() {
    let t = tempfile::tempdir().unwrap();
    for (emulator, keys) in [("eden", "keys/prod.keys"), ("ryujinx", "system/prod.keys")] {
        let root = t.path().join(emulator);
        assert_eq!(env(emulator, &root).switch_keys(), None, "no keys yet");
        write(&root, keys, b"header_key = 00");
        assert_eq!(env(emulator, &root).switch_keys(), Some(root.join(keys)));
    }
    write(t.path(), "keys/prod.keys", b"header_key = 00");
    assert_eq!(env("dolphin", t.path()).switch_keys(), None, "only a Switch emulator has them");
}
