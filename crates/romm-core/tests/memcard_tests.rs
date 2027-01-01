//! Which memory card DuckStation and PCSX2 really use: their own folders, names and per-game settings.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use romm_core::api::RommClient;
use romm_core::profiles;
use romm_core::route::{self, Kind, Plan};
use romm_core::state::{LocalRom, State};
use romm_core::sync::{ConflictPolicy, EmuEnv, Syncer};
use romm_core::unit::{self, Identity};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FF7: &str = "Final Fantasy VII (USA)";

fn rom(platform: &str, file: &str) -> LocalRom {
    LocalRom {
        rom_id: 1,
        platform_slug: platform.into(),
        launch_path: PathBuf::from(format!("/roms/{platform}/{file}")),
        stem: Path::new(file).file_stem().unwrap().to_string_lossy().into_owned(),
        ..Default::default()
    }
}

fn env(emulator: &str, root: &Path) -> EmuEnv {
    EmuEnv { profile: profiles::get(emulator).unwrap(), data_root: root.to_path_buf(), retroarch: None, core: None, xdg_config: None }
}

fn ps1() -> Identity {
    Identity { platform: "psx".into(), title_id: "SCUS-94163".into(), save_id: "SCUS-94163".into(), ..Default::default() }
}

fn plan(root: &Path, id: &Identity) -> Plan {
    route::plan(&env("duckstation", root), &rom("psx", "ff7.chd"), id).unwrap()
}

fn collect(root: &Path, id: &Identity) -> Option<unit::Unit> {
    let plan = plan(root, id);
    let Kind::Unit(route) = &plan.kind else { panic!("expected a unit") };
    unit::collect(route, id, &plan.content_name, None).unwrap()
}

fn ff7_card(blocks: usize) -> Vec<u8> {
    ps1_card(&[("BASCUS-94163FF7-S01", blocks)])
}

/// The unit a card makes, as read from the plainly named card. Sigil rebuilds a card around the game's saves,
/// so it is units that compare, not bytes.
fn unit_of(card: &[u8]) -> String {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "memcards/ff7_1.mcd", card);
    collect(t.path(), &ps1()).unwrap().content_hash
}

#[test]
fn duckstations_title_named_card_is_found_by_the_saves_on_it() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), &format!("memcards/{FF7}_1.mcd"), &ff7_card(1));
    let got = collect(t.path(), &ps1()).expect("the save DuckStation wrote");
    assert_eq!(got.content_hash, unit_of(&ff7_card(1)));
}

#[test]
fn a_download_goes_into_the_card_duckstation_reads() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), &format!("memcards/{FF7}_1.mcd"), &ff7_card(1));
    let id = ps1();
    let plan = plan(t.path(), &id);
    let Kind::Unit(route) = &plan.kind else { panic!("expected a unit") };
    unit::restore(route, &id, &plan.content_name, &ff7_card(2), Some("ff7.mcd"), None).unwrap();
    assert_eq!(collect(t.path(), &id).unwrap().content_hash, unit_of(&ff7_card(2)));
    assert!(!t.path().join("memcards/ff7_1.mcd").exists());
}

#[test]
fn a_moved_duckstation_card_folder_is_followed() {
    for (setting, at) in [("cards", "cards"), ("ABSOLUTE", "elsewhere")] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("data");
        let dir = if setting == "ABSOLUTE" { t.path().join(at) } else { root.join(at) };
        let value = if setting == "ABSOLUTE" { dir.to_string_lossy().into_owned() } else { setting.to_string() };
        write(&root, "settings.ini", format!("[MemoryCards]\nDirectory = {value}\n").as_bytes());
        write(&dir, "ff7_1.mcd", &ff7_card(1));
        assert_eq!(collect(&root, &ps1()).expect(setting).content_hash, unit_of(&ff7_card(1)), "{setting}");
    }
}

fn ps2() -> Identity {
    Identity { platform: "ps2".into(), title_id: "SLUS-20370".into(), save_id: "BASLUS-20370".into(), ..Default::default() }
}

fn pcsx2_options_and_folder(root: &Path) -> (Vec<(String, String)>, bool) {
    let plan = route::plan(&env("pcsx2", root), &rom("ps2", "kh.iso"), &ps2()).unwrap();
    let Kind::Unit(route) = plan.kind else { panic!("expected a unit") };
    (route.options.clone(), route.is_relocated())
}

#[test]
fn a_moved_pcsx2_card_folder_is_followed() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "inis/PCSX2.ini", b"[Folders]\nMemoryCards = cards\n");
    assert!(pcsx2_options_and_folder(t.path()).1);
}

#[test]
fn pcsx2s_per_game_card_wins_over_the_global_one() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "inis/PCSX2.ini", b"[MemoryCards]\nSlot1_Filename = Mcd001.ps2\n");
    write(t.path(), "gamesettings/SLUS-20370_1A2B3C4D.ini", b"[MemoryCards]\nSlot1_Filename = KH.ps2\n");
    assert_eq!(pcsx2_options_and_folder(t.path()).0, [("Slot1_Filename".to_string(), "KH.ps2".to_string())]);
}

fn route_cards(root: &Path, emulator: &str, platform: &str, id: &Identity) -> unit::Cards {
    let plan = route::plan(&env(emulator, root), &rom(platform, "ff7.chd"), id).unwrap();
    let Kind::Unit(route) = plan.kind else { panic!("expected a unit") };
    route.cards
}

#[test]
fn a_rom_named_card_left_beside_the_title_card_is_passed_over() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "memcards/ff7_1.mcd", &ff7_card(1));
    write(t.path(), &format!("memcards/{FF7}_1.mcd"), &ff7_card(2));
    assert_eq!(collect(t.path(), &ps1()).unwrap().content_hash, unit_of(&ff7_card(2)));
}

#[test]
fn other_games_cards_and_the_shared_card_are_not_taken_for_this_games() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "memcards/Crash Bandicoot (USA)_1.mcd", &ps1_card(&[("BASCUS-94900CRASH", 1)]));
    write(t.path(), "memcards/shared_card_1.mcd", &ff7_card(1));
    write(t.path(), "memcards/notes_1.mcd", b"not a card");
    assert_eq!(route_cards(t.path(), "duckstation", "psx", &ps1()), unit::Cards::default());
}

#[test]
fn two_title_cards_for_one_game_are_not_guessed_between() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), &format!("memcards/{FF7}_1.mcd"), &ff7_card(1));
    write(t.path(), "memcards/Final Fantasy VII (USA) (Disc 1)_1.mcd", &ff7_card(2));
    let why = route_cards(t.path(), "duckstation", "psx", &ps1()).unclear.expect("refused");
    assert!(why.contains(FF7) && why.contains("(Disc 1)"), "{why}");
}

#[test]
fn the_title_card_is_only_looked_for_when_duckstation_would_use_one() {
    let file_title = "[MemoryCards]\nCard1Type = PerGameFileTitle\n";
    for (global, game) in [(file_title, None), ("", Some("[MemoryCards]\nCard1Type = Shared\n"))] {
        let t = tempfile::tempdir().unwrap();
        write(t.path(), "settings.ini", global.as_bytes());
        if let Some(game) = game {
            write(t.path(), "gamesettings/SCUS-94163.ini", game.as_bytes());
        }
        write(t.path(), &format!("memcards/{FF7}_1.mcd"), &ff7_card(1));
        assert_eq!(route_cards(t.path(), "duckstation", "psx", &ps1()).content_name, None);
    }
}

#[test]
fn a_games_own_card_is_part_of_where_its_save_lives() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "gamesettings/SLUS-20370_1A2B3C4D.ini", b"[MemoryCards]\nSlot1_Filename = KH.ps2\n");
    assert_eq!(route_cards(t.path(), "pcsx2", "ps2", &ps2()).own, ["Slot1_Filename=KH.ps2"]);
    // Naming the usual card changes nothing, so what was synced before still counts.
    write(t.path(), "gamesettings/SLUS-20370_1A2B3C4D.ini", b"[MemoryCards]\nSlot1_Filename = Mcd001.ps2\n");
    assert_eq!(route_cards(t.path(), "pcsx2", "ps2", &ps2()), unit::Cards::default());
}

#[test]
fn pcsx2_revisions_that_name_different_cards_are_not_guessed_between() {
    let t = tempfile::tempdir().unwrap();
    write(t.path(), "gamesettings/SLUS-20370_1A2B3C4D.ini", b"[MemoryCards]\nSlot1_Filename = a.ps2\n");
    write(t.path(), "gamesettings/SLUS-20370_99999999.ini", b"[MemoryCards]\nSlot1_Filename = b.ps2\n");
    assert!(route_cards(t.path(), "pcsx2", "ps2", &ps2()).unclear.is_some());
}

/// The app has no way to know DuckStation's title for a game before a card carries it, so a first download can go
/// into a card DuckStation ignores. What it then creates must not be taken for newer progress on top of that.
#[tokio::test]
async fn a_change_of_card_is_a_conflict_on_a_snapshot_server_not_an_upload() {
    let server = MockServer::start().await;
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("duckstation");
    std::fs::create_dir_all(&data).unwrap();
    let disc = t.path().join("ff7.chd");
    std::fs::write(&disc, b"").unwrap();
    let game = LocalRom { rom_id: 7, launch_path: disc.clone(), path: disc.clone(), ..rom("psx", "ff7.chd") };
    let mut state = State::default();
    state.roms.insert(7, LocalRom { identity: Some(Identity { source: disc.to_string_lossy().into_owned(), ..ps1() }), ..game.clone() });

    let theirs = {
        let other = tempfile::tempdir().unwrap();
        write(other.path(), "memcards/ff7_1.mcd", &ff7_card(2));
        collect(other.path(), &ps1()).unwrap()
    };
    let snapshot = json!({"id": 900, "digest": "d900", "channel_id": "c1", "created_at": "2026-01-02T03:04:05Z", "save": {
        "id": 500, "file_name": "ff7.mcd", "file_size_bytes": theirs.data.len(), "content_hash": theirs.content_hash,
        "identity_hash": theirs.content_hash, "download_path": "/api/saves/500/content"}});
    let routes = [
        ("/api/heartbeat", json!({"SAVE_SYNC": {}})),
        ("/api/roms/7", json!({"id": 7, "name": "ff7", "fs_name": "ff7.chd", "fs_name_no_ext": "ff7", "platform_id": 1,
            "platform_slug": "psx", "platform_fs_slug": "psx", "files": [{"id": 70, "rom_id": 7, "file_name": "ff7.chd", "file_size_bytes": 1, "is_top_level": true}]})),
        ("/api/channels", json!([{"id": "c1", "label": "default", "is_own": true, "rom_file_id": 70, "current": snapshot}])),
        ("/api/snapshots/900", snapshot.clone()),
    ];
    for (at, body) in routes {
        Mock::given(method("GET")).and(path(at)).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&server).await;
    }
    Mock::given(method("GET")).and(path("/api/saves/500/content")).respond_with(ResponseTemplate::new(200).set_body_bytes(theirs.data.clone())).mount(&server).await;

    let client = RommClient::new(&server.uri(), Some("rmm_test".into()), false).unwrap();
    let env = env("duckstation", &data);
    let backups = t.path().join("backups");
    let mut syncer = Syncer { client: &client, device_id: "dev-1", state: &mut state, backup_dir: backups, policy: ConflictPolicy::Ask };

    let first = syncer.sync_rom(&game, &env, None).await.unwrap();
    assert!(first.failed.is_empty(), "{:?}", first.failed);
    assert!(data.join("memcards/ff7_1.mcd").is_file(), "the download: {first:?}");

    write(&data, &format!("memcards/{FF7}_1.mcd"), &ff7_card(1));
    let second = syncer.sync_rom(&game, &env, None).await.unwrap();
    assert_eq!(second.conflicts.len(), 1, "{second:?}");
    let posted: Vec<_> = server.received_requests().await.unwrap().into_iter().filter(|r| r.method.as_str() == "POST").map(|r| r.url.path().to_string()).collect();
    assert!(posted.is_empty(), "{posted:?}");

    write(&data, "memcards/Final Fantasy VII (USA) (Disc 1)_1.mcd", &ff7_card(1));
    let cards = || std::fs::read_dir(data.join("memcards")).unwrap().map(|e| std::fs::read(e.unwrap().path()).unwrap()).collect::<Vec<_>>();
    let before = cards();
    let third = syncer.sync_rom(&game, &env, None).await.unwrap();
    assert!(third.failed.iter().any(|f| f.contains("several memory cards")), "{third:?}");
    assert!(cards() == before, "a card was written although it isn't known which one the game uses");
}
