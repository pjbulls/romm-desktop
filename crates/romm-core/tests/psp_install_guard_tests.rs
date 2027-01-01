//! REMOVE-WITH-SIGIL-bce368c: TEMPORARY. DELETE THIS WHOLE FILE when `crates/sigil-sys` vendors Sigil
//! `bce368c` or later, together with the guard in `src/unit.rs`. `DESIGN.md` lists every step.
//!
//! One test here FAILS on that Sigil, on purpose, so the guard can't be forgotten. Don't fix the test.

mod common;

use common::*;
use romm_core::unit::{self, Identity, Route};

/// Monster Hunter Freedom Unite and Peace Walker: the game's id and the folder it installs to.
const GAMES: [(&str, &str); 2] = [("ULES01213", "ULES01213DAT"), ("ULUS10509", "ULUS10509DAT")];

fn identity(id: &str) -> Identity {
    Identity { platform: "psp".into(), title_id: id.into(), save_id: id.into(), ..Default::default() }
}

fn route(stick: &std::path::Path) -> Route {
    Route { layout: "ppsspp_standalone".into(), platform: "psp".into(), root: stick.join("PSP"), options: vec![], sd_card: None, profile: None, moved: vec![], cards: Default::default() }
}

fn put_folder(stick: &std::path::Path, folder: &str, file: &str, data: &[u8]) {
    write(stick, &format!("PSP/SAVEDATA/{folder}/PARAM.SFO"), &psp_save_sfo());
    write(stick, &format!("PSP/SAVEDATA/{folder}/{file}"), data);
}

fn read(stick: &std::path::Path, rel: &str) -> Vec<u8> {
    std::fs::read(stick.join("PSP/SAVEDATA").join(rel)).unwrap_or_default()
}

#[test]
fn restoring_a_save_never_deletes_an_install_it_lacks() {
    for (id, install) in GAMES {
        let save = format!("{id}QCT");
        let theirs = tempfile::tempdir().unwrap();
        put_folder(theirs.path(), &save, "DATA.BIN", b"theirs");
        let incoming = unit::collect(&route(theirs.path()), &identity(id), "x.iso", None).unwrap().unwrap();

        let mine = tempfile::tempdir().unwrap();
        put_folder(mine.path(), &save, "DATA.BIN", b"mine");
        put_folder(mine.path(), install, "INSTALL.BIN", b"install");
        unit::restore(&route(mine.path()), &identity(id), "x.iso", &incoming.data, None, None).unwrap();

        assert_eq!(read(mine.path(), &format!("{save}/DATA.BIN")), b"theirs", "{id}");
        assert_eq!(read(mine.path(), &format!("{install}/INSTALL.BIN")), b"install", "{id}");
    }
}

#[test]
fn the_install_is_still_uploaded_and_written_back() {
    for (id, install) in GAMES {
        let mine = tempfile::tempdir().unwrap();
        put_folder(mine.path(), &format!("{id}QCT"), "DATA.BIN", b"mine");
        put_folder(mine.path(), install, "INSTALL.BIN", b"install");
        let sent = unit::collect(&route(mine.path()), &identity(id), "x.iso", None).unwrap().unwrap();
        assert!(
            zip_entries(&sent.data).contains(&format!("{install}/INSTALL.BIN")),
            "REMOVE-WITH-SIGIL-bce368c: expected after bumping Sigil. Remove the PSP install guard and delete this file (see DESIGN.md)"
        );

        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(other.path().join("PSP/SAVEDATA")).unwrap();
        unit::restore(&route(other.path()), &identity(id), "x.iso", &sent.data, None, None).unwrap();
        assert_eq!(read(other.path(), &format!("{install}/INSTALL.BIN")), b"install", "{id}");
    }
}
