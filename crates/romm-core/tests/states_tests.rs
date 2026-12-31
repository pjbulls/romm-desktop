mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use romm_core::api::RommClient;
use romm_core::paths::{Os, PathCtx};
use romm_core::profiles;
use romm_core::retroarch;
use romm_core::saves::md5_bytes;
use romm_core::state::{state_key, LocalRom, State, StateRecord};
use romm_core::session::SyncCtx;
use romm_core::states::{overview, overview_or_local, sync_states, StateOptions, StateStatus};
use romm_core::sync::{ConflictPolicy, EmuEnv};
use common::ReportExt;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn ra_env(root: &Path) -> EmuEnv {
    EmuEnv {
        profile: profiles::get("retroarch").unwrap(),
        data_root: root.to_path_buf(),
        retroarch: Some(retroarch::layout(root, Os::Linux, &PathCtx::default())),
        core: None,
        xdg_config: None,
    }
}

fn diff_env(id: &str, root: &Path) -> EmuEnv {
    EmuEnv { profile: profiles::get(id).unwrap(), data_root: root.to_path_buf(), retroarch: None, core: None, xdg_config: None }
}

fn rom(stem: &str) -> LocalRom {
    LocalRom { rom_id: 7, name: stem.into(), platform_slug: "snes".into(), path: PathBuf::from("/r"), launch_path: PathBuf::from("/r/x"), stem: stem.into(), ..Default::default() }
}

fn st(id: i64, name: &str, size: u64, updated: &str, emu: &str) -> Value {
    json!({"id": id, "rom_id": 7, "file_name": name, "file_size_bytes": size, "emulator": emu, "updated_at": updated, "missing_from_fs": false, "core": null})
}

async fn mock_list(server: &MockServer, items: Vec<Value>) {
    Mock::given(method("GET")).and(path("/api/states")).and(query_param("rom_id", "7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(items)).mount(server).await;
}

async fn mock_content(server: &MockServer, id: i64, bytes: &[u8]) {
    Mock::given(method("GET")).and(path(format!("/api/states/{id}/content")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.to_vec())).mount(server).await;
}

async fn reqs(server: &MockServer, m: &str, re: &str) -> Vec<Request> {
    let re = regex_lite(re);
    server.received_requests().await.unwrap().into_iter()
        .filter(|r| r.method.as_str() == m && re(r.url.path())).collect()
}
fn regex_lite(p: &str) -> impl Fn(&str) -> bool + '_ {
    move |actual| match p.strip_suffix('*') { Some(pre) => actual.starts_with(pre), None => actual == p }
}

fn client(s: &MockServer) -> RommClient { RommClient::new(&s.uri(), Some("rmm_t".into()), false).unwrap() }
fn q(r: &Request) -> HashMap<String, String> { r.url.query_pairs().into_owned().collect() }
fn opts() -> StateOptions { StateOptions::default() }
fn as_device(id: &str) -> StateOptions { StateOptions { device_id: Some(id.into()), ..opts() } }

fn write(p: &Path, b: &[u8]) { std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::write(p, b).unwrap(); }

fn baseline(db: &mut State, name: &str, local: &[u8], updated: &str, size: u64, id: i64) {
    db.states.insert(state_key(7, "retroarch", name), StateRecord {
        server_id: Some(id), local_hash: md5_bytes(local), server_updated_at: updated.into(), server_size: size, ..Default::default()
    });
}

fn contains(dir: &Path, needle: &[u8]) -> bool {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(d) { for e in rd.flatten() { let p = e.path(); if p.is_dir() { walk(&p, out) } else { out.push(p) } } }
    }
    let mut v = vec![]; walk(dir, &mut v);
    v.iter().any(|p| std::fs::read(p).map(|b| b == needle).unwrap_or(false))
}

async fn serve(name: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/states")).and(query_param("rom_id", "7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(vec![json!({
            "id": 1, "rom_id": 7, "file_name": name, "file_size_bytes": 5,
            "emulator": "retroarch", "updated_at": "T1", "missing_from_fs": false, "core": null
        })]))
        .mount(&server).await;
    Mock::given(method("GET")).and(path("/api/states/1/content"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PWNED".to_vec()))
        .mount(&server).await;
    server
}

async fn run(server: &MockServer, root: &Path) -> romm_core::states::StateReport {
    let client = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let mut db = State::default();
    sync_states(&client, &mut db, &root.join("bak"), &rom("Zelda"), &ra_env(&root.join("ra")), ConflictPolicy::KeepBoth, &StateOptions::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn new_local_state_is_uploaded_with_its_thumbnail_and_baselined() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(5, "Zelda.state1", 2, "T1", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    write(&t.path().join("ra/states/Zelda.state1.png"), b"PNGDATA");
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert_eq!(rep.uploaded, ["Zelda.state1"], "the .png is a thumbnail, not a state");
    let up = &reqs(&server, "POST", "/api/states").await[0];
    assert_eq!(q(up)["rom_id"], "7");
    assert_eq!(q(up)["emulator"], "retroarch");
    let body = String::from_utf8_lossy(&up.body);
    assert!(body.contains("name=\"stateFile\"") && body.contains("filename=\"Zelda.state1\"") && body.contains("v1"), "{body}");
    assert!(body.contains("name=\"screenshotFile\"") && body.contains("PNGDATA"), "thumbnail must ride along");
    let rec = &db.states[&state_key(7, "retroarch", "Zelda.state1")];
    assert_eq!((rec.server_id, rec.server_updated_at.as_str(), rec.local_hash.as_str()), (Some(5), "T1", md5_bytes(b"v1").as_str()));
}

#[tokio::test]
async fn fresh_device_downloads_only_this_emulators_states() {
    let server = MockServer::start().await;
    mock_list(&server, vec![
        st(1, "Zelda.state1", 3, "T1", "retroarch"),
        st(2, "Zelda.state.auto", 4, "T1", "retroarch"),
        st(3, "Zelda.state9", 5, "T1", "emulatorjs"),                          // another emulator's
        st(4, "Zelda.state2.conflict-20260101T000000", 6, "T1", "retroarch"), // archived conflict copy
    ]).await;
    mock_content(&server, 1, b"one").await;
    mock_content(&server, 2, b"auto").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert_eq!(rep.downloaded, ["Zelda.state.auto", "Zelda.state1"]);
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"one");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state.auto")).unwrap(), b"auto");
    assert!(!t.path().join("ra/states/Zelda.state9").exists() && !t.path().join("ra/states/Zelda.state2.conflict-20260101T000000").exists());
    assert!(reqs(&server, "GET", "/api/states/3/content").await.is_empty());
    assert!(!t.path().join("ra/states/Zelda.state1.romm-dl").exists(), "temp file must be gone");
    assert_eq!(db.states[&state_key(7, "retroarch", "Zelda.state1")].server_updated_at, "T1");
}

#[tokio::test]
async fn only_local_changed_replaces_the_server_copy_in_place() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 2, "T1", "retroarch")]).await;
    Mock::given(method("PUT")).and(path("/api/states/5"))
        .respond_with(ResponseTemplate::new(200).set_body_json(st(5, "Zelda.state1", 2, "T2", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.uploaded, ["Zelda.state1"]);
    assert!(reqs(&server, "POST", "/api/states").await.is_empty(), "must update, not create a duplicate");
    let rec = &db.states[&state_key(7, "retroarch", "Zelda.state1")];
    assert_eq!((rec.server_updated_at.as_str(), rec.local_hash.as_str()), ("T2", md5_bytes(b"v2").as_str()));
}

#[tokio::test]
async fn a_new_state_names_the_device_that_wrote_it() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(5, "Zelda.state1", 2, "T1", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &as_device("dev-1")).await.unwrap();
    assert_eq!(rep.uploaded, ["Zelda.state1"]);
    let up = &reqs(&server, "POST", "/api/states").await[0];
    assert_eq!((q(up)["rom_id"].as_str(), q(up)["emulator"].as_str(), q(up)["device_id"].as_str()), ("7", "retroarch", "dev-1"));
}

#[tokio::test]
async fn a_replaced_state_names_the_device_too() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 2, "T1", "retroarch")]).await;
    Mock::given(method("PUT")).and(path("/api/states/5"))
        .respond_with(ResponseTemplate::new(200).set_body_json(st(5, "Zelda.state1", 2, "T2", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &as_device("dev-1")).await.unwrap();
    assert_eq!(rep.uploaded, ["Zelda.state1"]);
    let up = &reqs(&server, "PUT", "/api/states/5").await[0];
    assert_eq!(q(up).get("device_id").map(String::as_str), Some("dev-1"));
}

#[tokio::test]
async fn without_a_device_no_device_is_named() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(5, "Zelda.state1", 2, "T1", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    let up = &reqs(&server, "POST", "/api/states").await[0];
    assert!(!q(up).contains_key("device_id"), "{:?}", q(up));
}

#[tokio::test]
async fn only_server_changed_downloads_and_backs_up_the_old_local_file() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 6, "T2", "retroarch")]).await;
    mock_content(&server, 5, b"newer!").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let bak = t.path().join("bak");
    let rep = sync_states(&client(&server), &mut db, &bak, &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.downloaded, ["Zelda.state1"]);
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"newer!");
    assert!(contains(&bak, b"v1"), "previous local state must be backed up");
}

#[tokio::test]
async fn identical_files_seen_for_the_first_time_are_verified_not_rewritten() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 2, "T1", "retroarch")]).await;
    mock_content(&server, 5, b"v1").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    let bak = t.path().join("bak");
    let rep = sync_states(&client(&server), &mut db, &bak, &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!((rep.unchanged, rep.uploaded.len(), rep.downloaded.len()), (1, 0, 0));
    assert!(reqs(&server, "PUT", "/api/states/*").await.is_empty() && reqs(&server, "POST", "/api/states").await.is_empty());
    assert!(!t.path().join("ra/states/Zelda.state1.romm-dl").exists());
    assert!(!bak.exists(), "nothing was overwritten, so nothing to back up");
    assert!(db.states.contains_key(&state_key(7, "retroarch", "Zelda.state1")), "baseline recorded for next time");
}

#[tokio::test]
async fn different_files_seen_for_the_first_time_keep_both() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 6, "T1", "retroarch")]).await;
    mock_content(&server, 5, b"SERVER").await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(9, "archived", 5, "T1", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL");
    let mut db = State::default();
    let bak = t.path().join("bak");
    let rep = sync_states(&client(&server), &mut db, &bak, &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    let up = &reqs(&server, "POST", "/api/states").await[0];
    let body = String::from_utf8_lossy(&up.body);
    assert!(body.contains("filename=\"Zelda.state1.conflict-") && body.contains("LOCAL"), "local copy archived under a conflict name: {body}");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"SERVER");
    assert!(contains(&bak, b"LOCAL"));
    assert_eq!((rep.archived.len(), rep.downloaded.len(), rep.failed.len()), (1, 1, 0));
}

#[tokio::test]
async fn both_changed_with_ask_policy_touches_nothing() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 6, "T2", "retroarch")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::Ask, &opts()).await.unwrap();
    assert_eq!(rep.conflict_names(), ["Zelda.state1"]);
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"LOCAL2");
    assert_eq!(reqs(&server, "GET", "/api/states/5/content").await.len() + reqs(&server, "POST", "/api/states").await.len() + reqs(&server, "PUT", "/api/states/5").await.len(), 0);
}

#[tokio::test]
async fn both_changed_device_wins_overwrites_the_server() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 6, "T2", "retroarch")]).await;
    Mock::given(method("PUT")).and(path("/api/states/5"))
        .respond_with(ResponseTemplate::new(200).set_body_json(st(5, "Zelda.state1", 6, "T3", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::DeviceWins, &opts()).await.unwrap();
    assert_eq!(rep.uploaded, ["Zelda.state1"]);
    assert_eq!(db.states[&state_key(7, "retroarch", "Zelda.state1")].server_updated_at, "T3");
}

#[tokio::test]
async fn a_state_deleted_locally_stays_deleted_until_the_server_copy_changes() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 2, "T1", "retroarch")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(rep.downloaded.is_empty());
    assert!(reqs(&server, "GET", "/api/states/5/content").await.is_empty());
}

#[tokio::test]
async fn oversized_states_are_skipped_in_both_directions() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(8, "Zelda.state2", 5000, "T1", "retroarch")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), &[0u8; 5000]);
    let mut db = State::default();
    let small = StateOptions { max_bytes: 1000, ..opts() };
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &small).await.unwrap();
    assert_eq!(rep.skipped, ["Zelda.state1", "Zelda.state2"]);
    assert!(reqs(&server, "POST", "/api/states").await.is_empty() && reqs(&server, "GET", "/api/states/8/content").await.is_empty());
}

#[tokio::test]
async fn retroarch_state_sorting_blocks_new_downloads_with_a_clear_reason() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(1, "Zelda.state1", 3, "T1", "retroarch")]).await;
    mock_content(&server, 1, b"one").await;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ra");
    write(&root.join("retroarch.cfg"), b"sort_savestates_enable = \"true\"\n");
    let env = ra_env(&root);
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.failed.len(), 1);
    assert!(rep.failed[0].contains("sorts save states"), "{:?}", rep.failed);
    assert!(!root.join("states/Zelda.state1").exists());
}

#[tokio::test]
async fn overview_reports_each_status_without_changing_anything() {
    let server = MockServer::start().await;
    mock_list(&server, vec![
        st(1, "Zelda.state1", 2, "T1", "retroarch"),   // in sync
        st(2, "Zelda.state2", 2, "T9", "retroarch"),   // server newer
        st(3, "Zelda.state3", 2, "T1", "retroarch"),   // local newer
        st(4, "Zelda.state4", 2, "T1", "retroarch"),   // server only
        st(5, "Zelda.state5", 2, "T1", "retroarch"),   // unverified
    ]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let mut db = State::default();
    for (n, local, base_hash) in [("Zelda.state1", &b"aa"[..], &b"aa"[..]), ("Zelda.state2", b"bb", b"bb"), ("Zelda.state3", b"NEW", b"old")] {
        write(&t.path().join("ra/states").join(n), local);
        baseline(&mut db, n, base_hash, "T1", 2, 1);
    }
    write(&t.path().join("ra/states/Zelda.state5"), b"cc");
    write(&t.path().join("ra/states/Zelda.state6"), b"only here");
    let views = overview(Some(&client(&server)), &db, &rom("Zelda"), &env).await.unwrap();
    let status: HashMap<_, _> = views.iter().map(|v| (v.name.as_str(), v.status)).collect();
    assert_eq!(status["Zelda.state1"], StateStatus::InSync);
    assert_eq!(status["Zelda.state2"], StateStatus::ServerNewer);
    assert_eq!(status["Zelda.state3"], StateStatus::LocalNewer);
    assert_eq!(status["Zelda.state4"], StateStatus::ServerOnly);
    assert_eq!(status["Zelda.state5"], StateStatus::Unverified);
    assert_eq!(status["Zelda.state6"], StateStatus::LocalOnly);
    assert!(reqs(&server, "GET", "/api/states/*").await.is_empty(), "overview must not download anything");
    let off = overview(None, &db, &rom("Zelda"), &env).await.unwrap();
    assert!(off.iter().all(|v| matches!(v.status, StateStatus::LocalOnly | StateStatus::ServerOnly)));
}

#[tokio::test]
async fn an_unreachable_server_leaves_the_local_states_and_says_why() {
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state6"), b"only here");
    let db = State::default();
    let dead = RommClient::new("http://127.0.0.1:9", Some("rmm_test".into()), false).unwrap();

    let (views, why) = overview_or_local(Some(&dead), &db, &rom("Zelda"), &env).await.unwrap();
    assert_eq!(views.iter().map(|v| (v.name.as_str(), v.status)).collect::<Vec<_>>(), [("Zelda.state6", StateStatus::LocalOnly)]);
    assert!(why.is_some_and(|w| !w.is_empty()), "the caller needs the reason to tell the user");

    let (_, why) = overview_or_local(None, &db, &rom("Zelda"), &env).await.unwrap();
    assert!(why.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn dolphin_session_attributes_a_new_state_file_and_uploads_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/sync/negotiate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"session_id": 1, "operations": []}))).mount(&server).await;
    Mock::given(method("POST")).and(path_regex(r"^/api/sync/sessions/\d+/complete$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(31, "GALE01.s01", 5, "T1", "dolphin"))).mount(&server).await;

    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("dolphin");
    write(&root.join("StateSaves/GM4E01.s01"), b"other game");
    let env = diff_env("dolphin", &root);
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(r#"mkdir -p "$0/StateSaves"; printf slot1 > "$0/StateSaves/GALE01.s01""#)
        .arg(root.to_str().unwrap());

    let c = client(&server);
    let mut db = State::default();
    let r = rom("Melee");
    let (backups, state_opts) = (t.path().join("bak"), opts());
    let cx = SyncCtx { client: &c, device_id: "dev", backup_dir: &backups, policy: ConflictPolicy::KeepBoth, states: Some(&state_opts) };
    let out = romm_core::session::play(&cx, &mut db, &t.path().join("s.json"), &r, &env, cmd, || {}).await.unwrap();

    assert_eq!(out.changed_states, ["GALE01.s01"], "another game's existing state must not be attributed to this one");
    assert_eq!(out.state_push.as_ref().unwrap().uploaded, ["GALE01.s01"]);
    assert!(out.state_error.is_none(), "{out:?}");
    let up = &reqs(&server, "POST", "/api/states").await[0];
    assert_eq!(q(up)["emulator"], "dolphin");
    assert!(String::from_utf8_lossy(&up.body).contains("slot1"));
    assert_eq!(db.state_names["7:dolphin"], ["GALE01.s01"]);
    let again = State::load(&t.path().join("s.json")).unwrap();
    assert!(again.states.contains_key(&state_key(7, "dolphin", "GALE01.s01")));
}

#[test]
fn screenshots_stored_next_to_ppsspp_states_are_ignored() {
    let t = tempfile::tempdir().unwrap();
    let env = diff_env("ppsspp", t.path());
    assert!(env.state_ignored("ULUS10336_1.01_0.jpg") && env.state_ignored("x.PNG"));
    assert!(!env.state_ignored("ULUS10336_1.01_0.ppst"));
    assert!(!diff_env("dolphin", t.path()).state_ignored("GALE01.s01"));
}

async fn mock_empty_negotiate(server: &MockServer) {
    Mock::given(method("POST")).and(path("/api/sync/negotiate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"session_id": 42, "operations": []}))).mount(server).await;
    Mock::given(method("POST")).and(path_regex(r"^/api/sync/sessions/\d+/complete$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(server).await;
}

#[tokio::test]
async fn a_round_syncs_the_saves_and_then_the_states() {
    let server = MockServer::start().await;
    mock_empty_negotiate(&server).await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(5, "Zelda.state1", 2, "T1", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let (c, bak, o) = (client(&server), t.path().join("bak"), opts());
    let ctx = SyncCtx { client: &c, device_id: "dev", backup_dir: &bak, policy: ConflictPolicy::KeepBoth, states: Some(&o) };
    let mut db = State::default();

    let round = ctx.sync_game(&mut db, &rom("Zelda"), &env, None).await;

    round.saves.expect("the saves half ran");
    assert_eq!(round.states.expect("states were on").expect("the states half ran").uploaded, ["Zelda.state1"]);
    assert_eq!(reqs(&server, "POST", "/api/sync/negotiate").await.len(), 1);
    assert_eq!(q(&reqs(&server, "POST", "/api/states").await[0]).get("device_id").map(String::as_str), Some("dev"));
}

#[tokio::test]
async fn a_round_with_states_off_never_asks_the_server_about_them() {
    let server = MockServer::start().await;
    mock_empty_negotiate(&server).await;
    mock_list(&server, vec![st(1, "Zelda.state1", 3, "T1", "retroarch")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let (c, bak) = (client(&server), t.path().join("bak"));
    let ctx = SyncCtx { client: &c, device_id: "dev", backup_dir: &bak, policy: ConflictPolicy::KeepBoth, states: None };

    let round = ctx.sync_game(&mut State::default(), &rom("Zelda"), &env, None).await;

    assert!(round.saves.is_ok());
    assert!(round.states.is_none(), "states were not asked for");
    assert!(reqs(&server, "GET", "/api/states").await.is_empty() && reqs(&server, "POST", "/api/states").await.is_empty());
}

#[tokio::test]
async fn saves_that_cannot_be_synced_do_not_stop_the_states() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/sync/negotiate")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(5, "Zelda.state1", 2, "T1", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let (c, bak, o) = (client(&server), t.path().join("bak"), opts());
    let ctx = SyncCtx { client: &c, device_id: "dev", backup_dir: &bak, policy: ConflictPolicy::KeepBoth, states: Some(&o) };

    let round = ctx.sync_game(&mut State::default(), &rom("Zelda"), &env, None).await;

    assert!(round.saves.is_err(), "the failure is reported, not raised");
    assert_eq!(round.states.expect("states were on").expect("and ran").uploaded, ["Zelda.state1"]);
}

#[tokio::test]
async fn states_that_cannot_be_synced_do_not_discard_the_saves_result() {
    let server = MockServer::start().await;
    mock_empty_negotiate(&server).await;
    Mock::given(method("GET")).and(path("/api/states")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let (c, bak, o) = (client(&server), t.path().join("bak"), opts());
    let ctx = SyncCtx { client: &c, device_id: "dev", backup_dir: &bak, policy: ConflictPolicy::KeepBoth, states: Some(&o) };

    let round = ctx.sync_game(&mut State::default(), &rom("Zelda"), &env, None).await;

    assert!(round.saves.is_ok(), "the saves were synced and that stands");
    assert!(round.states.expect("states were on").is_err());
}

#[tokio::test]
async fn a_state_the_server_no_longer_has_is_left_alone_not_re_uploaded_and_not_deleted() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5); // what was last exchanged, and it hasn't changed since

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert!(db.states.contains_key(&state_key(7, "retroarch", "Zelda.state1")), "the baseline stays, so that the next sync decides the same");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"v1", "the local state is left alone");
    assert!(rep.uploaded.is_empty() && rep.downloaded.is_empty() && rep.failed.is_empty(), "{rep:?}");
    assert!(reqs(&server, "POST", "/api/states").await.is_empty() && reqs(&server, "PUT", "/api/states/*").await.is_empty(), "and not put back");
}

#[tokio::test]
async fn a_state_the_server_no_longer_has_stays_gone_on_every_sync_after_it_was_forgotten() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);

    for round in 1..=3 {
        let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
        assert!(rep.uploaded.is_empty() && rep.downloaded.is_empty() && rep.failed.is_empty(), "round {round}: {rep:?}");
        assert!(reqs(&server, "POST", "/api/states").await.is_empty(), "round {round}: the state was put back on the server");
    }
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"v1", "the local state is left alone");
}

#[tokio::test]
async fn a_state_the_server_lost_is_uploaded_again_if_it_changed_here() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(201).set_body_json(st(9, "Zelda.state1", 6, "T5", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert_eq!(rep.uploaded, ["Zelda.state1"]);
    assert_eq!(db.states[&state_key(7, "retroarch", "Zelda.state1")].server_id, Some(9));
}

#[tokio::test]
async fn server_wins_replaces_the_local_state_after_keeping_a_copy_of_it() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 6, "T2", "retroarch")]).await;
    mock_content(&server, 5, b"SERVER").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5); // both sides have changed since

    let bak = t.path().join("bak");
    let rep = sync_states(&client(&server), &mut db, &bak, &rom("Zelda"), &env, ConflictPolicy::ServerWins, &opts()).await.unwrap();

    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"SERVER");
    assert!(contains(&bak, b"LOCAL2"), "what was replaced is kept");
    assert_eq!(rep.downloaded, ["Zelda.state1"]);
    assert!(rep.uploaded.is_empty() && rep.conflicts.is_empty(), "{rep:?}");
    let rec = &db.states[&state_key(7, "retroarch", "Zelda.state1")];
    assert_eq!((rec.server_updated_at.as_str(), rec.local_hash.as_str()), ("T2", md5_bytes(b"SERVER").as_str()));
    assert!(reqs(&server, "PUT", "/api/states/*").await.is_empty() && reqs(&server, "POST", "/api/states").await.is_empty());
}

#[tokio::test]
async fn server_wins_on_first_sight_uses_the_copy_it_already_fetched_to_compare() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 6, "T2", "retroarch")]).await;
    mock_content(&server, 5, b"SERVER").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL!");
    let mut db = State::default();

    let bak = t.path().join("bak");
    let rep = sync_states(&client(&server), &mut db, &bak, &rom("Zelda"), &env, ConflictPolicy::ServerWins, &opts()).await.unwrap();

    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"SERVER");
    assert!(contains(&bak, b"LOCAL!"));
    assert_eq!(rep.downloaded, ["Zelda.state1"]);
    assert_eq!(reqs(&server, "GET", "/api/states/5/content").await.len(), 1, "one download, not two");
    assert!(!t.path().join("ra/states/Zelda.state1.romm-dl").exists(), "no staging file is left behind");
}

#[tokio::test]
async fn a_state_both_sides_have_but_never_compared_is_skipped_when_the_servers_is_over_the_limit() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(8, "Zelda.state1", 5000, "T1", "retroarch")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL");
    let mut db = State::default();

    let small = StateOptions { max_bytes: 1000, ..opts() };
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &small).await.unwrap();

    assert_eq!(rep.skipped, ["Zelda.state1"]);
    assert!(reqs(&server, "GET", "/api/states/8/content").await.is_empty(), "the big file is not downloaded to find out");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"LOCAL");
    assert!(db.states.is_empty(), "and nothing is claimed to be in sync");
}

#[tokio::test]
async fn a_relative_state_name_with_dotdot_cannot_leave_the_states_folder() {
    let t = tempfile::tempdir().unwrap();
    let server = serve("../../escaped.state").await;
    let rep = run(&server, t.path()).await;

    let escaped = t.path().join("escaped.state"); // ra/states/../../escaped.state
    assert!(
        !escaped.exists(),
        "TRAVERSAL: the server's name `../../escaped.state` wrote {} ({:?}). report: downloaded={:?} failed={:?}",
        escaped.display(),
        std::fs::read(&escaped).ok(),
        rep.downloaded,
        rep.failed
    );
}

#[tokio::test]
async fn an_absolute_state_name_cannot_replace_the_states_folder() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("absolute-target.state");
    let server = serve(&target.to_string_lossy()).await;
    let rep = run(&server, t.path()).await;

    assert!(
        !target.exists(),
        "TRAVERSAL: the absolute name {} was written as-is (Path::join replaces the base). report: downloaded={:?} failed={:?}",
        target.display(),
        rep.downloaded,
        rep.failed
    );
}

const CHANNEL: &str = "6f1c1a52-6a4f-4a53-9d9e-3b6a4f6d2f10";

fn held(mut v: Value) -> Value {
    v["channel_id"] = json!(CHANNEL);
    v
}

fn refused(detail: &str) -> ResponseTemplate {
    ResponseTemplate::new(409).set_body_json(json!({ "detail": detail }))
}

#[tokio::test]
async fn a_state_a_sync_channel_holds_is_left_alone_without_asking_to_rewrite_it() {
    let server = MockServer::start().await;
    mock_list(&server, vec![held(st(5, "Zelda.state1", 2, "T1", "retroarch"))]).await;
    Mock::given(method("PUT")).and(path("/api/states/5")).respond_with(refused("The state belongs to a sync channel.")).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert_eq!(rep.managed, ["Zelda.state1"]);
    assert!(rep.failed.is_empty() && rep.uploaded.is_empty(), "{rep:?}");
    assert!(rep.is_clean(), "left alone on purpose: nothing to report as wrong");
    assert!(reqs(&server, "PUT", "/api/states/*").await.is_empty() && reqs(&server, "POST", "/api/states").await.is_empty(), "no write is attempted");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"v2", "the local file is untouched");
    let rec = &db.states[&state_key(7, "retroarch", "Zelda.state1")];
    assert_eq!((rec.server_updated_at.as_str(), rec.local_hash.as_str()), ("T1", md5_bytes(b"v1").as_str()), "the baseline does not pretend it was synced");
}

#[tokio::test]
async fn a_write_romm_refuses_for_a_sync_channel_is_left_alone_when_the_listing_gave_no_warning() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    Mock::given(method("POST")).and(path("/api/states")).respond_with(refused("The upload would replace a state that belongs to a sync channel.")).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert_eq!(rep.managed, ["Zelda.state1"]);
    assert!(rep.failed.is_empty() && rep.uploaded.is_empty(), "{rep:?}");
    assert_eq!(reqs(&server, "POST", "/api/states").await.len(), 1, "it had to ask once to find out");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"v1");
    assert!(db.states.get(&state_key(7, "retroarch", "Zelda.state1")).is_none_or(|r| r.server_id.is_none()), "nothing is recorded as uploaded");
}

#[tokio::test]
async fn an_update_romm_refuses_for_a_sync_channel_is_left_alone_too() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 2, "T1", "retroarch")]).await; // no channel_id: not predicted
    Mock::given(method("PUT")).and(path("/api/states/5")).respond_with(refused("The state belongs to a sync channel.")).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.managed, ["Zelda.state1"]);
    assert!(rep.failed.is_empty() && rep.uploaded.is_empty(), "{rep:?}");
}

#[tokio::test]
async fn a_409_that_is_not_about_a_sync_channel_is_still_a_failure() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(5, "Zelda.state1", 2, "T1", "retroarch")]).await;
    Mock::given(method("PUT")).and(path("/api/states/5")).respond_with(refused("Something else is in the way.")).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(rep.managed.is_empty(), "{rep:?}");
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    assert!(rep.failed[0].contains("Zelda.state1"), "{:?}", rep.failed);
}

#[tokio::test]
async fn keeping_this_pcs_state_cannot_overwrite_one_a_sync_channel_holds() {
    let server = MockServer::start().await;
    mock_list(&server, vec![held(st(5, "Zelda.state1", 6, "T2", "retroarch"))]).await;
    Mock::given(method("PUT")).and(path("/api/states/5")).respond_with(refused("The state belongs to a sync channel.")).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"LOCAL2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5); // both sides changed since
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::DeviceWins, &opts()).await.unwrap();

    assert_eq!(rep.managed, ["Zelda.state1"]);
    assert!(rep.failed.is_empty() && rep.uploaded.is_empty() && rep.downloaded.is_empty(), "{rep:?}");
    assert!(reqs(&server, "PUT", "/api/states/*").await.is_empty(), "no write is attempted");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"LOCAL2", "the user's choice stands for their own file");
}

#[tokio::test]
async fn a_state_a_sync_channel_holds_is_still_downloaded_when_the_server_has_a_newer_one() {
    let server = MockServer::start().await;
    mock_list(&server, vec![held(st(5, "Zelda.state1", 6, "T2", "retroarch"))]).await;
    mock_content(&server, 5, b"newer!").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v1");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 5);
    let bak = t.path().join("bak");
    let rep = sync_states(&client(&server), &mut db, &bak, &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.downloaded, ["Zelda.state1"]);
    assert!(rep.managed.is_empty(), "{rep:?}");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"newer!");
    assert!(contains(&bak, b"v1"), "the old local state is still backed up first");
}

#[tokio::test]
async fn overview_says_a_changed_state_a_sync_channel_holds_will_not_be_uploaded() {
    let server = MockServer::start().await;
    mock_list(&server, vec![
        held(st(1, "Zelda.state1", 2, "T1", "retroarch")), // changed here, held
        st(2, "Zelda.state2", 2, "T1", "retroarch"),       // changed here, not held
    ]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let mut db = State::default();
    for (n, id) in [("Zelda.state1", 1), ("Zelda.state2", 2)] {
        write(&t.path().join("ra/states").join(n), b"NEW");
        baseline(&mut db, n, b"old", "T1", 2, id);
    }
    let views = overview(Some(&client(&server)), &db, &rom("Zelda"), &env).await.unwrap();
    let status: HashMap<_, _> = views.iter().map(|v| (v.name.as_str(), v.status)).collect();
    assert_eq!(status["Zelda.state1"], StateStatus::Managed);
    assert_eq!(status["Zelda.state2"], StateStatus::LocalNewer);
}

#[test]
fn a_listed_state_is_held_by_a_channel_only_when_it_names_one() {
    use romm_core::api::types::StateInfo;
    let parse = |extra: Value| {
        let mut v = st(1, "x", 1, "T", "retroarch");
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) { o.extend(e.clone()) }
        serde_json::from_value::<StateInfo>(v).unwrap()
    };
    assert!(!parse(json!({})).is_channel_managed(), "a server before 5.5 has no such field");
    assert!(!parse(json!({"channel_id": null})).is_channel_managed());
    assert!(!parse(json!({"channel_id": ""})).is_channel_managed());
    assert!(parse(json!({"channel_id": CHANNEL})).is_channel_managed());
}


fn st_hashed(id: i64, name: &str, size: u64, updated: &str, content_hash: Option<&str>) -> Value {
    let mut v = st(id, name, size, updated, "retroarch");
    v["content_hash"] = json!(content_hash);
    v
}

fn baseline_hashed(db: &mut State, name: &str, local: &[u8], updated: &str, size: u64, id: i64, server_hash: &str) {
    db.states.insert(state_key(7, "retroarch", name), StateRecord {
        server_id: Some(id), local_hash: md5_bytes(local), server_updated_at: updated.into(),
        server_size: size, server_hash: server_hash.into(), ..Default::default()
    });
}

#[tokio::test]
async fn a_pruned_state_whose_hash_is_unchanged_is_neither_downloaded_nor_rewritten() {
    let same = md5_bytes(b"v1");
    let server = MockServer::start().await;
    mock_list(&server, vec![st_hashed(1, "Zelda.state1", 2, "T-PRUNE", Some(&same))]).await;
    mock_content(&server, 1, b"v1").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let local = t.path().join("ra/states/Zelda.state1");
    write(&local, b"v1");
    let mut db = State::default();
    baseline_hashed(&mut db, "Zelda.state1", b"v1", "T1", 2, 1, &same);

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(rep.downloaded.is_empty() && rep.conflicts.is_empty() && rep.failed.is_empty(), "{rep:?}");
    assert!(reqs(&server, "GET", "/api/states/1/content").await.is_empty(), "no transfer for the same bytes");
    assert!(!t.path().join("bak").exists(), "and no backup of a file that was never replaced");
}

#[tokio::test]
async fn a_pruned_state_deleted_on_purpose_stays_deleted() {
    let same = md5_bytes(b"v1");
    let server = MockServer::start().await;
    mock_list(&server, vec![st_hashed(1, "Zelda.state1", 2, "T-PRUNE", Some(&same))]).await;
    mock_content(&server, 1, b"v1").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let mut db = State::default();
    baseline_hashed(&mut db, "Zelda.state1", b"v1", "T1", 2, 1, &same);

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(rep.downloaded.is_empty(), "{rep:?}");
    assert!(!t.path().join("ra/states/Zelda.state1").exists(), "the state the user removed did not come back");
}

#[tokio::test]
async fn a_pruned_state_with_no_hash_is_downloaded_but_not_written_over_the_same_bytes() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st_hashed(1, "Zelda.state1", 2, "T-PRUNE", None)]).await;
    mock_content(&server, 1, b"v1").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let local = t.path().join("ra/states/Zelda.state1");
    write(&local, b"v1");
    let before = std::fs::metadata(&local).unwrap().modified().unwrap();
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 1);

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(rep.downloaded.is_empty() && rep.failed.is_empty() && rep.unchanged == 1, "{rep:?}");
    assert_eq!(std::fs::metadata(&local).unwrap().modified().unwrap(), before, "the file was not replaced");
    assert!(!t.path().join("bak").exists(), "nor backed up");
    assert!(!t.path().join("ra/states/Zelda.state1.romm-dl").exists(), "the temp file is gone");
    assert_eq!(db.states[&state_key(7, "retroarch", "Zelda.state1")].server_updated_at, "T-PRUNE");
    let again = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(again.unchanged, 1);
    assert_eq!(reqs(&server, "GET", "/api/states/1/content").await.len(), 1, "one download in all, not one per sync");
}

#[tokio::test]
async fn a_state_that_did_change_is_still_downloaded_with_a_backup() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st_hashed(1, "Zelda.state1", 2, "T2", Some(&md5_bytes(b"v2")))]).await;
    mock_content(&server, 1, b"v2").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    let local = t.path().join("ra/states/Zelda.state1");
    write(&local, b"v1");
    let mut db = State::default();
    baseline_hashed(&mut db, "Zelda.state1", b"v1", "T1", 2, 1, &md5_bytes(b"v1"));

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.downloaded, ["Zelda.state1"], "{rep:?}");
    assert_eq!(std::fs::read(&local).unwrap(), b"v2");
    assert!(contains(&t.path().join("bak"), b"v1"), "the replaced file was backed up");
    assert_eq!(db.states[&state_key(7, "retroarch", "Zelda.state1")].server_hash, md5_bytes(b"v2"), "and the hash is kept");
}

#[tokio::test]
async fn two_sides_that_came_to_the_same_bytes_are_not_a_conflict() {
    let now = md5_bytes(b"v2");
    let server = MockServer::start().await;
    mock_list(&server, vec![st_hashed(1, "Zelda.state1", 2, "T-PRUNE", Some(&now))]).await;
    mock_content(&server, 1, b"v2").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"v2");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"v1", "T1", 2, 1);

    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(rep.archived.is_empty() && rep.conflicts.is_empty() && rep.downloaded.is_empty() && rep.unchanged == 1, "{rep:?}");
    assert!(reqs(&server, "POST", "/api/states").await.is_empty(), "no archive copy of a state the server already has");
    assert_eq!(db.states[&state_key(7, "retroarch", "Zelda.state1")].server_hash, now);
}

async fn collision_run(policy: ConflictPolicy, listed: Vec<Value>) -> (MockServer, romm_core::report::TransferReport, State, tempfile::TempDir) {
    let server = MockServer::start().await;
    mock_list(&server, listed).await;
    Mock::given(method("POST")).and(path("/api/states")).respond_with(ResponseTemplate::new(201).set_body_json(st(3, "Zelda.state1", 2, "T2", "retroarch"))).mount(&server).await;
    Mock::given(method("PUT")).and(path("/api/states/3")).respond_with(ResponseTemplate::new(200).set_body_json(st(3, "Zelda.state1", 2, "T2", "retroarch"))).mount(&server).await;
    mock_content(&server, 3, b"THEIRS").await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"MINE");
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, policy, &opts()).await.unwrap();
    (server, rep, db, t)
}

#[tokio::test]
async fn a_local_state_whose_name_another_emulator_holds_is_a_conflict_under_every_policy() {
    for policy in [ConflictPolicy::KeepBoth, ConflictPolicy::ServerWins, ConflictPolicy::DeviceWins, ConflictPolicy::Ask] {
        let (server, rep, db, t) = collision_run(policy, vec![st(3, "Zelda.state1", 6, "T1", "snes9x")]).await;

        assert_eq!(rep.conflicts.len(), 1, "{policy:?}: {rep:?}");
        let c = &rep.conflicts[0];
        assert_eq!((c.rom_id, c.file_name.as_str(), c.server_updated_at.as_deref()), (7, "Zelda.state1", Some("T1")), "{policy:?}");
        let reason = c.reason.as_deref().unwrap_or_default();
        assert!(reason.contains("'snes9x'") && reason.contains("replace"), "{policy:?}: the user is told whose state it is: {reason}");
        assert!(!rep.is_clean(), "{policy:?}: a conflict is for the user to see");
        assert!(rep.uploaded.is_empty() && rep.downloaded.is_empty() && rep.archived.is_empty() && rep.failed.is_empty() && rep.managed.is_empty(), "{policy:?}: {rep:?}");

        let writes: Vec<_> = server.received_requests().await.unwrap().into_iter().filter(|r| r.method.as_str() != "GET").collect();
        assert!(writes.is_empty(), "{policy:?}: nothing is written to RomM: {writes:?}");
        assert!(reqs(&server, "GET", "/api/states/3/content").await.is_empty(), "{policy:?}: the other emulator's state is not fetched");
        assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"MINE", "{policy:?}: the local file is untouched");
        assert!(!t.path().join("bak").exists(), "{policy:?}: nothing was replaced, so nothing was backed up");
        assert!(db.states.is_empty(), "{policy:?}: nothing is recorded as synced");
    }
}

#[tokio::test]
async fn a_state_with_no_emulator_tag_is_another_sources_just_the_same() {
    let mut untagged = st(3, "Zelda.state1", 6, "T1", "x");
    untagged["emulator"] = Value::Null;
    let (server, rep, _db, _t) = collision_run(ConflictPolicy::KeepBoth, vec![untagged]).await;

    assert_eq!(rep.conflicts.len(), 1, "{rep:?}");
    assert!(rep.conflicts[0].reason.as_deref().unwrap_or_default().contains("another source"), "{:?}", rep.conflicts[0].reason);
    assert!(server.received_requests().await.unwrap().iter().all(|r| r.method.as_str() == "GET"), "nothing is written to RomM");
}

#[tokio::test]
async fn another_emulators_state_under_a_different_name_is_no_collision() {
    let (server, rep, _db, _t) = collision_run(ConflictPolicy::KeepBoth, vec![st(8, "Zelda.state9", 6, "T1", "snes9x")]).await;

    assert!(rep.conflicts.is_empty() && rep.failed.is_empty(), "{rep:?}");
    assert_eq!(rep.uploaded, ["Zelda.state1"], "the file is new to RomM, as it always was");
    assert_eq!(reqs(&server, "POST", "/api/states").await.len(), 1);
}

#[tokio::test]
async fn a_state_a_sync_channel_holds_under_another_emulator_stays_managed_not_a_conflict() {
    let server = MockServer::start().await;
    mock_list(&server, vec![held(st(3, "Zelda.state1", 6, "T1", "snes9x"))]).await;
    Mock::given(method("POST")).and(path("/api/states")).respond_with(refused("The upload would replace a state that belongs to a sync channel.")).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"MINE");
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();

    assert_eq!(rep.managed, ["Zelda.state1"], "{rep:?}");
    assert!(rep.conflicts.is_empty() && rep.failed.is_empty() && rep.uploaded.is_empty(), "{rep:?}");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"MINE");
}

#[tokio::test]
async fn a_state_romm_no_longer_has_on_disk_is_not_a_collision() {
    let mut gone = st(3, "Zelda.state1", 6, "T1", "snes9x");
    gone["missing_from_fs"] = json!(true);
    let (_server, rep, _db, _t) = collision_run(ConflictPolicy::KeepBoth, vec![gone]).await;

    assert!(rep.conflicts.is_empty() && rep.failed.is_empty(), "{rep:?}");
    assert_eq!(rep.uploaded, ["Zelda.state1"], "{rep:?}");
}

#[tokio::test]
async fn the_overview_shows_a_name_collision_as_the_conflict_a_sync_would_report() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(3, "Zelda.state1", 6, "T1", "snes9x")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = ra_env(&t.path().join("ra"));
    write(&t.path().join("ra/states/Zelda.state1"), b"MINE");
    let db = State::default();

    let views = overview(Some(&client(&server)), &db, &rom("Zelda"), &env).await.unwrap();
    assert_eq!(views.len(), 1, "the other emulator's state is not listed as this emulator's");
    assert_eq!((views[0].name.as_str(), views[0].status), ("Zelda.state1", StateStatus::Conflict));
    assert_eq!(views[0].server_size, None, "and its size is not shown as this file's server copy");

    let off = overview(None, &db, &rom("Zelda"), &env).await.unwrap();
    assert_eq!(off[0].status, StateStatus::LocalOnly, "offline, nothing is known about the server");
}

fn core_env(root: &Path) -> EmuEnv {
    EmuEnv { core: Some("snes9x".into()), ..ra_env(root) }
}

/// A state the way Argosy uploads it: the core for an emulator, and the time in the name.
fn argosy(id: i64, stamp: &str, ext: &str) -> Value {
    st(id, &format!("Zelda (U) [{stamp}].{ext}"), 3, "2026-12-01T00:00:00+00:00", "snes9x")
}

async fn argosy_run(server: &MockServer, db: &mut State, env: &EmuEnv, root: &Path, policy: ConflictPolicy) -> romm_core::states::StateReport {
    sync_states(&client(server), db, &root.join("bak"), &rom("Zelda"), env, policy, &opts()).await.unwrap()
}

#[tokio::test]
async fn argosys_states_are_taken_into_their_slots_and_not_sent_back() {
    let server = MockServer::start().await;
    mock_list(&server, vec![
        argosy(1, "2026-12-20_10-00-00", "state0"),
        argosy(2, "2026-12-19_10-00-00", "state1"),
        argosy(3, "2026-12-20_10-00-00", "state1"),
    ]).await;
    mock_content(&server, 1, b"s00").await;
    mock_content(&server, 3, b"s01").await;
    let t = tempfile::tempdir().unwrap();
    let env = core_env(&t.path().join("ra"));
    let mut db = State::default();

    let before = overview(Some(&client(&server)), &db, &rom("Zelda"), &env).await.unwrap();
    assert_eq!(before.iter().map(|v| (v.name.as_str(), v.status)).collect::<Vec<_>>(), [("Zelda.state", StateStatus::ServerOnly), ("Zelda.state1", StateStatus::ServerOnly)]);

    let rep = argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::Ask).await;
    assert!(rep.is_clean(), "{rep:?}");
    assert_eq!(rep.downloaded, ["Zelda.state", "Zelda.state1"]);
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"s01", "the newest for the slot");

    let again = argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::Ask).await;
    assert_eq!((again.downloaded.len(), again.uploaded.len(), again.unchanged), (0, 0, 2), "{again:?}");
    assert!(reqs(&server, "POST", "/api/states").await.is_empty());
    let after = overview(Some(&client(&server)), &db, &rom("Zelda"), &env).await.unwrap();
    assert!(after.iter().all(|v| v.status == StateStatus::InSync), "{after:?}");
}

#[tokio::test]
async fn saving_over_a_slot_taken_from_argosy_uploads_it_as_this_apps_own() {
    let server = MockServer::start().await;
    mock_list(&server, vec![argosy(1, "2026-12-20_10-00-00", "state1")]).await;
    mock_content(&server, 1, b"one").await;
    Mock::given(method("POST")).and(path("/api/states"))
        .respond_with(ResponseTemplate::new(200).set_body_json(st(9, "Zelda.state1", 4, "T9", "retroarch"))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let env = core_env(&t.path().join("ra"));
    let mut db = State::default();
    argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::Ask).await;

    write(&t.path().join("ra/states/Zelda.state1"), b"mine");
    let rep = argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::Ask).await;
    assert_eq!(rep.uploaded, ["Zelda.state1"], "{rep:?}");
    assert_eq!(q(&reqs(&server, "POST", "/api/states").await[0])["emulator"], "retroarch");
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state1")).unwrap(), b"mine");
}

#[tokio::test]
async fn a_newer_argosy_state_does_not_silently_replace_one_made_here() {
    let server = MockServer::start().await;
    mock_list(&server, vec![argosy(1, "2030-01-01_10-00-00", "state1")]).await;
    mock_content(&server, 1, b"their").await;
    let t = tempfile::tempdir().unwrap();
    let env = core_env(&t.path().join("ra"));
    let slot = t.path().join("ra/states/Zelda.state1");
    write(&slot, b"mine");
    let mut db = State::default();

    let asked = argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::Ask).await;
    assert_eq!(asked.conflicts.len(), 1, "{asked:?}");
    assert_eq!(std::fs::read(&slot).unwrap(), b"mine");
    assert!(reqs(&server, "POST", "/api/states").await.is_empty());

    let taken = argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::ServerWins).await;
    assert_eq!(taken.downloaded, ["Zelda.state1"], "{taken:?}");
    assert_eq!(std::fs::read(&slot).unwrap(), b"their");
    let stamped = std::fs::read_dir(t.path().join("bak")).unwrap().next().unwrap().unwrap().path();
    assert_eq!(std::fs::read(stamped.join("retroarch/states/Zelda.state1")).unwrap(), b"mine", "what was there is backed up");
}

#[tokio::test]
async fn states_argosy_banked_in_the_channel_are_taken() {
    let server = MockServer::start().await;
    let mut banked = st(3, "Zelda (U).state.auto", 4, "2026-12-20T10:00:00+00:00", "libretro");
    banked["channel_id"] = json!("chan-1");
    let mut superseded = st(2, "Zelda (U) old.state.auto", 3, "2026-12-19T10:00:00+00:00", "libretro");
    superseded["channel_id"] = json!("chan-1");
    mock_list(&server, vec![superseded, banked]).await;
    mock_content(&server, 3, b"auto").await;
    for (at, body) in [
        ("/api/heartbeat", json!({"SYSTEM": {"VERSION": "5.5.2"}, "SAVE_SYNC": {}})),
        ("/api/roms/7", json!({"id": 7, "name": "Zelda", "fs_name": "Zelda.sfc", "platform_id": 1, "platform_slug": "snes", "platform_fs_slug": "snes",
            "files": [{"id": 70, "rom_id": 7, "file_name": "Zelda.sfc", "category": null, "missing_from_fs": false, "is_top_level": true}]})),
        ("/api/channels", json!([{"id": "chan-1", "label": "default", "is_own": true, "is_hardcore": false, "rom_file_id": 70,
            "current": {"id": 5, "channel_id": "chan-1", "states": {"snes9x": {"auto": {"id": 3}}}}}])),
    ] {
        Mock::given(method("GET")).and(path(at)).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&server).await;
    }
    let t = tempfile::tempdir().unwrap();
    let env = core_env(&t.path().join("ra"));
    let mut db = State::default();

    let rep = argosy_run(&server, &mut db, &env, t.path(), ConflictPolicy::Ask).await;
    assert!(rep.is_clean(), "{rep:?}");
    assert_eq!(rep.downloaded, ["Zelda.state.auto"]);
    assert_eq!(std::fs::read(t.path().join("ra/states/Zelda.state.auto")).unwrap(), b"auto");
}

#[tokio::test]
async fn a_new_state_goes_into_the_core_folder_retroarch_already_made() {
    let server = MockServer::start().await;
    mock_list(&server, vec![argosy(1, "2026-12-20_10-00-00", "state1")]).await;
    mock_content(&server, 1, b"one").await;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ra");
    write(&root.join("retroarch.cfg"), b"sort_savestates_enable = \"true\"\n");
    std::fs::create_dir_all(root.join("states/Snes9x")).unwrap();
    let mut db = State::default();

    let rep = argosy_run(&server, &mut db, &core_env(&root), t.path(), ConflictPolicy::Ask).await;
    assert_eq!(rep.downloaded, ["Zelda.state1"], "{rep:?}");
    assert!(root.join("states/Snes9x/Zelda.state1").is_file());
}

fn sorted_states(root: &Path) -> EmuEnv {
    write(&root.join("retroarch.cfg"), b"sort_savestates_enable = \"true\"\n");
    let mut env = ra_env(root);
    env.core = Some("snes9x".into());
    env
}

#[tokio::test]
async fn another_systems_state_of_the_same_name_is_not_uploaded() {
    let server = MockServer::start().await;
    mock_list(&server, vec![]).await;
    let t = tempfile::tempdir().unwrap();
    let env = sorted_states(&t.path().join("ra"));
    write(&t.path().join("ra/states/Genesis Plus GX/Zelda.state1"), b"GENESIS-STATE");
    let mut db = State::default();
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert!(reqs(&server, "POST", "/api/states").await.is_empty(), "{rep:?}");
}

#[tokio::test]
async fn a_state_left_in_another_cores_folder_is_neither_sent_nor_replaced() {
    let server = MockServer::start().await;
    mock_list(&server, vec![st(1, "Zelda.state1", 5, "T1", "retroarch")]).await;
    let t = tempfile::tempdir().unwrap();
    let env = sorted_states(&t.path().join("ra"));
    let left = t.path().join("ra/states/Snes9x/Zelda.state1");
    write(&left, b"old");
    let mut db = State::default();
    baseline(&mut db, "Zelda.state1", b"newer", "T1", 5, 1);
    let record = db.states.get_mut(&state_key(7, "retroarch", "Zelda.state1")).unwrap();
    record.local_mtime_ns = u128::MAX;
    record.folder = Some(t.path().join("ra/states/bsnes").to_string_lossy().into_owned());
    let rep = sync_states(&client(&server), &mut db, &t.path().join("bak"), &rom("Zelda"), &env, ConflictPolicy::KeepBoth, &opts()).await.unwrap();
    assert_eq!(rep.unchanged, 1, "{rep:?}");
    assert!(reqs(&server, "POST", "/api/states").await.is_empty() && reqs(&server, "PUT", "/api/states/1").await.is_empty());
    assert_eq!(std::fs::read(&left).unwrap(), b"old");
}
