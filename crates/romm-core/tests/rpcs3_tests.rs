mod common;

use std::path::Path;

use common::*;
use romm_core::api::RommClient;
use romm_core::profiles;
use romm_core::state::{save_key, LocalRom, State};
use romm_core::session::SyncCtx;
use romm_core::sync::{ConflictPolicy, EmuEnv};
use romm_core::unit;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const DEVICE: &str = "dev-1";
const SERVER_TIME: &str = "2026-01-02T03:04:05Z";

fn env(root: &Path) -> EmuEnv {
    EmuEnv { profile: profiles::get("rpcs3").unwrap(), data_root: root.to_path_buf(), retroarch: None, core: None, xdg_config: None }
}

/// A disc dump as RomM serves it, unpacked by the installer: `PS3_GAME/PARAM.SFO` and `PS3_GAME/USRDIR/EBOOT.BIN`.
fn ps3_folder_game(dir: &Path, folder: &str, title_id: &str) -> LocalRom {
    let root = dir.join(folder);
    write(&root, "PS3_GAME/PARAM.SFO", &sfo(&[("TITLE_ID", title_id), ("TITLE", "Test Game")]));
    write(&root, "PS3_GAME/USRDIR/EBOOT.BIN", b"SCE\0 not readable, as on a real disc");
    write(&root, "PS3_GAME/USRDIR/data/ARCHIVE.BIN", &[7u8; 64]);
    let launch = romm_core::library::find_launch_file(&root).unwrap();
    LocalRom {
        rom_id: 7,
        name: folder.into(),
        platform_slug: "ps3".into(),
        path: root,
        stem: launch.file_stem().unwrap().to_string_lossy().into_owned(),
        launch_path: launch,
        ..Default::default()
    }
}

fn stored_json(id: i64, name: &str, hash: &str) -> Value {
    json!({"id": id, "rom_id": 7, "file_name": name, "file_size_bytes": 1, "emulator": "rpcs3", "slot": "autosave", "content_hash": hash, "updated_at": SERVER_TIME})
}

async fn mock_negotiate_once(server: &MockServer, ops: Vec<Value>) {
    Mock::given(method("POST"))
        .and(path("/api/sync/negotiate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"session_id": 42, "operations": ops})))
        .up_to_n_times(1)
        .mount(server)
        .await;
}

async fn mock_complete(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path_regex(r"^/api/sync/sessions/\d+/complete$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(server)
        .await;
}

async fn reqs(server: &MockServer, m: &str, p: &str) -> Vec<Request> {
    server.received_requests().await.unwrap().into_iter().filter(|r| r.method.as_str() == m && r.url.path() == p).collect()
}

#[test]
fn the_title_id_of_a_folder_dump_comes_from_its_param_sfo_not_the_eboot() {
    let t = tempfile::tempdir().unwrap();
    let g = ps3_folder_game(t.path(), "Game", "BLUS30443");
    assert!(g.launch_path.ends_with("PS3_GAME/USRDIR/EBOOT.BIN"), "{:?}", g.launch_path);
    let id = unit::identify(&g.launch_path, "ps3");
    assert_eq!(id.title_id, "BLUS30443", "{id:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_ps3_play_session_uploads_the_games_own_save_folders_and_nothing_else() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("rpcs3"); // what RPCS3 calls its config dir; dev_hdd0 sits in it
    // another game's save and the user's profile were there before this session
    write(&root, "dev_hdd0/home/00000001/localusername", b"Player");
    write(&root, "dev_hdd0/home/00000001/savedata/BLES00001-SAVE/PARAM.SFO", &sfo(&[("TITLE", "Other")]));
    write(&root, "dev_hdd0/home/00000001/savedata/BLES00001-SAVE/GAME.DAT", &[b'Z'; 90]);
    let r = ps3_folder_game(&t.path().join("roms"), "Test Game", "BLUS30443");
    let name = "Test Game.zip";

    let server = MockServer::start().await;
    mock_negotiate_once(&server, vec![]).await; // before the game
    mock_negotiate_once(&server, vec![json!({"action": "upload", "save_id": null, "rom_id": 7, "file_name": name, "slot": "autosave", "emulator": "rpcs3", "reason": "new"})]).await;
    Mock::given(method("POST"))
        .and(path("/api/saves"))
        .respond_with(ResponseTemplate::new(201).set_body_json(stored_json(21, name, "SERVERHASH")))
        .mount(&server)
        .await;
    mock_complete(&server).await;

    // the "emulator": RPCS3 writes two save folders for the game it ran
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(r#"d="$0/dev_hdd0/home/00000001/savedata"; mkdir -p "$d/BLUS30443-AUTOSAVE" "$d/BLUS30443GAMEDATA" && printf SAVE > "$d/BLUS30443-AUTOSAVE/SAVE.DAT" && printf DATA > "$d/BLUS30443GAMEDATA/GAMEDATA.DAT" && printf SFO > "$d/BLUS30443-AUTOSAVE/PARAM.SFO""#)
        .arg(&root);

    let c = RommClient::new(&server.uri(), Some("rmm_test".into()), false).unwrap();
    let mut st = State::default();
    let backups = t.path().join("bak");
    let cx = SyncCtx { client: &c, device_id: DEVICE, backup_dir: &backups, policy: ConflictPolicy::KeepBoth, states: None };
    let out = romm_core::session::play(&cx, &mut st, &t.path().join("state.json"), &r, &env(&root), cmd, || {}).await.unwrap();
    assert!(out.pull_error.is_none() && out.push_error.is_none(), "{out:?}");

    let ups = reqs(&server, "POST", "/api/saves").await;
    assert_eq!(ups.len(), 1, "one unit for the game");
    let body = String::from_utf8_lossy(&ups[0].body).into_owned();
    for needle in ["BLUS30443-AUTOSAVE/SAVE.DAT", "BLUS30443GAMEDATA/GAMEDATA.DAT"] {
        assert!(body.contains(needle), "missing {needle}");
    }
    for needle in ["BLES00001", "GAME.DAT", "dev_hdd0", "romm-bundle.json"] {
        assert!(!body.contains(needle), "must not contain {needle}");
    }
    let q: std::collections::HashMap<String, String> = ups[0].url.query_pairs().into_owned().collect();
    assert_eq!(q["emulator"], "rpcs3");
    assert_eq!(q["slot"], "autosave");
    assert!(st.saves.contains_key(&save_key(7, "rpcs3")), "the save is recorded under the rpcs3 label");
}
