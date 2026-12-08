use std::collections::HashMap;

use romm_core::api::RommClient;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn rom_json(id: i64) -> Value {
    json!({
        "id": id, "name": format!("Game {id}"), "fs_name": format!("game{id}.sfc"), "fs_name_no_ext": format!("game{id}"),
        "fs_size_bytes": 10, "platform_id": 3, "platform_slug": "snes", "platform_fs_slug": "snes",
        "has_multiple_files": false, "files": [],
        "some_future_field": {"ignored": true}
    })
}

#[tokio::test]
async fn pair_code_exchange_needs_no_auth_and_returns_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/client-tokens/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1, "name": "desktop", "scopes": ["roms.read", "assets.write"], "user_id": 1, "raw_token": "rmm_abc", "device_id": null
        })))
        .mount(&server)
        .await;
    let t = RommClient::exchange_pair_code(&server.uri(), " 12345678 ", false).await.unwrap();
    assert_eq!(t.raw_token, "rmm_abc");
    assert_eq!(t.scopes, ["roms.read", "assets.write"]);
    let req = &server.received_requests().await.unwrap()[0];
    assert!(req.headers.get("authorization").is_none());
    assert_eq!(req.body_json::<Value>().unwrap(), json!({"code": "12345678"}));
}

#[tokio::test]
async fn bad_pair_code_surfaces_status() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/client-tokens/exchange"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"detail": "Invalid or expired code"})))
        .mount(&server)
        .await;
    let err = RommClient::exchange_pair_code(&server.uri(), "00000000", false).await.unwrap_err();
    assert_eq!(err.status(), Some(404));
    assert!(err.to_string().contains("Invalid or expired code"));
}

/// What a failing call reports of the server's reply: the status, and at most the first 500 bytes of
/// the body, cut where a character ends. (A cut inside a character used to panic the request.)
async fn error_body_of(body: String) -> String {
    let server = MockServer::start().await;
    // 404, not a 5xx: those are retried, which would only slow these tests down.
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(404).set_body_string(body)).mount(&server).await;
    match authed(&server).heartbeat().await.unwrap_err() {
        romm_core::Error::Status { status, body, .. } => {
            assert_eq!(status, 404);
            body
        }
        other => panic!("expected a status error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_short_error_body_is_reported_whole() {
    assert_eq!(error_body_of("upstream timed out".into()).await, "upstream timed out");
}

#[tokio::test]
async fn a_long_error_body_is_cut_at_500_bytes() {
    assert_eq!(error_body_of("x".repeat(2000)).await, "x".repeat(500));
}

#[tokio::test]
async fn an_error_body_cut_inside_a_two_byte_character_backs_up_to_the_character_before() {
    // `é` is bytes 499 and 500: byte 500 is not where a character starts.
    let body = format!("{}é{}", "a".repeat(499), "b".repeat(100));
    assert_eq!(error_body_of(body).await, "a".repeat(499));
}

#[tokio::test]
async fn an_error_body_cut_inside_a_four_byte_character_backs_up_to_the_character_before() {
    // The emoji is bytes 497 to 500, so the cut at 500 lands inside it.
    let body = format!("{}🎮{}", "a".repeat(497), "b".repeat(100));
    assert_eq!(error_body_of(body).await, "a".repeat(497));
}

#[tokio::test]
async fn a_character_that_ends_exactly_at_the_limit_is_kept() {
    // `é` is bytes 498 and 499, so the first 500 bytes end right after it.
    let body = format!("{}é{}", "a".repeat(498), "b".repeat(100));
    let got = error_body_of(body).await;
    assert_eq!(got.len(), 500);
    assert_eq!(got, format!("{}é", "a".repeat(498)));
}

#[tokio::test]
async fn platforms_include_firmware_and_tolerate_extra_fields() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/platforms"))
        .and(header("authorization", "Bearer rmm_t"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "id": 5, "slug": "psx", "fs_slug": "psx", "name": "PlayStation", "display_name": "Sony PlayStation", "rom_count": 12,
            "igdb_id": 7, "future": 1,
            "firmware": [{"id": 9, "platform_id": 5, "file_name": "scph5501.bin", "file_size_bytes": 524288,
                          "md5_hash": "490f666e1afb15b7362b406ed1cea246", "is_verified": true, "missing_from_fs": false}]
        }])))
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let ps = c.platforms().await.unwrap();
    assert_eq!(ps[0].title(), "Sony PlayStation");
    assert_eq!(ps[0].firmware[0].file_name, "scph5501.bin");
    assert!(ps[0].firmware[0].is_verified);
}

#[tokio::test]
async fn roms_sends_the_platform_and_the_page_it_is_asked_for() {
    let server = MockServer::start().await;
    let first: Vec<Value> = (1..=500).map(rom_json).collect();
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .and(query_param("offset", "0"))
        .and(query_param("limit", "500"))
        .and(query_param("platform_ids", "3"))
        .and(query_param("with_char_index", "false"))
        .and(query_param("with_provider_metadata", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": first, "total": 503, "limit": 500, "offset": 0})))
        .expect(1)
        .mount(&server)
        .await;
    let rest: Vec<Value> = (501..=503).map(rom_json).collect();
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .and(query_param("offset", "500"))
        .and(query_param("platform_ids", "3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": rest, "total": 503, "limit": 500, "offset": 500})))
        .expect(1)
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let page = c.roms(Some(3), None, 500, 0).await.unwrap();
    assert_eq!((page.items.len(), page.total), (500, Some(503)));
    let page = c.roms(Some(3), None, 500, 500).await.unwrap();
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.items[2].title(), "Game 503");
}

#[tokio::test]
async fn library_stops_at_the_total_instead_of_asking_for_an_empty_page() {
    // A listing whose size is an exact multiple of the page size ends on a full page. The total says so,
    // so there is no request for a page that can only be empty.
    let server = MockServer::start().await;
    let all: Vec<Value> = (1..=500).map(rom_json).collect();
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": all, "total": 500, "limit": 500, "offset": 0})))
        .expect(1)
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    assert_eq!(c.library(&mut |_, _| {}).await.unwrap().len(), 500);
}

#[tokio::test]
async fn search_term_is_sent() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .and(query_param("search_term", "zelda"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [], "total": 0, "limit": 50, "offset": 0})))
        .expect(1)
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    assert!(c.roms(None, Some("zelda"), 50, 0).await.unwrap().items.is_empty());
}

#[tokio::test]
async fn library_fetches_every_page_grouped_without_files_and_without_duplicates() {
    let server = MockServer::start().await;
    let first: Vec<Value> = (1..=500).map(rom_json).collect();
    // Page two repeats id 500 (the library changed between requests) and adds two more.
    let second: Vec<Value> = vec![rom_json(500), rom_json(501), rom_json(502)];
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .and(query_param("offset", "0"))
        .and(query_param("group_by_meta_id", "true"))
        .and(query_param("with_files", "false"))
        .and(query_param("order_by", "name"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": first, "total": 503, "limit": 500, "offset": 0})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .and(query_param("offset", "500"))
        .and(query_param("group_by_meta_id", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": second, "total": null, "limit": 500, "offset": 500})))
        .expect(1)
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let mut seen = Vec::new();
    let all = c.library(&mut |loaded, total| seen.push((loaded, total))).await.unwrap();

    assert_eq!(all.len(), 502, "the repeated row is dropped");
    assert_eq!(all.iter().filter(|r| r.id == 500).count(), 1);
    assert_eq!(seen, [(500, Some(503)), (502, Some(503))], "progress after each page, total known from the first");

    let reqs = server.received_requests().await.unwrap();
    let has_total_param = |i: usize| reqs[i].url.query_pairs().any(|(k, _)| k == "with_total");
    assert!(!has_total_param(0), "the first page asks for the count");
    assert!(reqs[1].url.query_pairs().any(|(k, v)| k == "with_total" && v == "false"), "later pages don't");
    assert!(reqs.iter().all(|r| !r.url.query_pairs().any(|(k, _)| k == "platform_ids" || k == "search_term")), "the whole library, filtered locally");
}

#[tokio::test]
async fn library_of_a_single_short_page_is_one_request() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [rom_json(1), rom_json(2)], "total": 2, "limit": 500, "offset": 0})))
        .expect(1)
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    assert_eq!(c.library(&mut |_, _| {}).await.unwrap().len(), 2);
}

#[tokio::test]
async fn an_empty_library_is_not_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [], "total": 0, "limit": 500, "offset": 0})))
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    assert!(c.library(&mut |_, _| {}).await.unwrap().is_empty());
}

#[tokio::test]
async fn sibling_roms_are_read_and_absent_ones_default_to_none() {
    let server = MockServer::start().await;
    let mut with = rom_json(1);
    with["sibling_roms"] = json!([
        {"id": 2, "name": "Game 1", "fs_name_no_tags": "game1", "fs_name_no_ext": "game1 (Japan)", "is_main_sibling": false, "sort_comparator": "game 1"},
        {"id": 3, "name": "Game 1", "fs_name_no_tags": "game1", "fs_name_no_ext": "game1 (Europe)", "is_main_sibling": true}
    ]);
    Mock::given(method("GET"))
        .and(path("/api/roms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [with, rom_json(9)], "total": 2, "limit": 500, "offset": 0})))
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let all = c.library(&mut |_, _| {}).await.unwrap();
    let ids: Vec<i64> = all[0].sibling_roms.iter().map(|s| s.id).collect();
    assert_eq!(ids, [2, 3]);
    assert!(all[0].sibling_roms[1].is_main_sibling);
    assert_eq!(all[0].sibling_roms[0].fs_name_no_ext, "game1 (Japan)");
    assert!(all[1].sibling_roms.is_empty(), "an older server that sends none still parses");
}

#[tokio::test]
async fn rom_sizes_reads_each_rom_once_in_order_and_skips_the_ones_that_fail() {
    let server = MockServer::start().await;
    let mut big = rom_json(3);
    big["fs_size_bytes"] = json!(300);
    big["has_multiple_files"] = json!(true);
    let mut small = rom_json(1);
    small["fs_size_bytes"] = json!(100);
    for (id, body) in [(1, small), (3, big)] {
        Mock::given(method("GET")).and(path(format!("/api/roms/{id}"))).respond_with(ResponseTemplate::new(200).set_body_json(body)).expect(1).mount(&server).await;
    }
    Mock::given(method("GET")).and(path("/api/roms/2")).respond_with(ResponseTemplate::new(404)).expect(1).mount(&server).await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();

    // 3 comes before 1, and 1 is asked for twice, 2 doesn't exist.
    let got = c.rom_sizes(&[3, 2, 1, 3, 1]).await;
    assert_eq!(
        got,
        [
            romm_core::api::types::RomSize { id: 3, bytes: 300, multi_file: true },
            romm_core::api::types::RomSize { id: 1, bytes: 100, multi_file: false },
        ]
    );
}

#[tokio::test]
async fn rom_sizes_of_nothing_asks_for_nothing() {
    let server = MockServer::start().await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    assert!(c.rom_sizes(&[]).await.is_empty());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rom_sizes_never_asks_for_more_than_a_bounded_number() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_json(rom_json(1))).mount(&server).await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let ids: Vec<i64> = (1..=100).collect();
    assert_eq!(c.rom_sizes(&ids).await.len(), 32);
    assert_eq!(server.received_requests().await.unwrap().len(), 32);
}

#[tokio::test]
async fn download_streams_to_file_and_leaves_no_part_file_on_failure() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms/1/content/game1.sfc"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![7u8; 100_000]))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/roms/2/content/game2.sfc"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let t = tempfile::tempdir().unwrap();

    let rom1: romm_core::api::types::Rom = serde_json::from_value(rom_json(1)).unwrap();
    let dest = t.path().join("snes/game1.sfc");
    let mut last = (0u64, None);
    c.download_rom(&rom1, &dest, &mut |d, tot| last = (d, tot)).await.unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), 100_000);
    assert_eq!(last.0, 100_000);
    assert!(!t.path().join("snes/game1.sfc.part").exists());

    let rom2: romm_core::api::types::Rom = serde_json::from_value(rom_json(2)).unwrap();
    let dest2 = t.path().join("snes/game2.sfc");
    let err = c.download_rom(&rom2, &dest2, &mut |_, _| {}).await.unwrap_err();
    assert_eq!(err.status(), Some(404));
    assert!(!dest2.exists() && !t.path().join("snes/game2.sfc.part").exists());
}

#[tokio::test]
async fn multi_file_download_requests_specific_file_ids() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms/9/content/Final%20Fantasy%20VII"))
        .and(query_param("file_ids", "11,12"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"zip".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let rom: romm_core::api::types::Rom = serde_json::from_value(json!({
        "id": 9, "name": "FF7", "fs_name": "Final Fantasy VII", "fs_name_no_ext": "Final Fantasy VII", "platform_id": 5,
        "platform_slug": "psx", "platform_fs_slug": "psx", "has_multiple_files": true,
        "files": [{"id": 11, "rom_id": 9, "file_name": "d1.cue"}, {"id": 12, "rom_id": 9, "file_name": "d2.cue"}]
    })).unwrap();
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let t = tempfile::tempdir().unwrap();
    c.download_rom(&rom, &t.path().join("ff7.zip"), &mut |_, _| {}).await.unwrap();
}

#[tokio::test]
async fn device_registration_is_sent_as_documented() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/devices"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"device_id": "uuid-1", "name": "Desk PC", "created_at": "2026-01-01T00:00:00Z"})))
        .mount(&server)
        .await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let d = c
        .register_device(&romm_core::api::types::DeviceRegistration {
            name: "Desk PC".into(),
            platform: "linux".into(),
            client: "romm-desktop".into(),
            client_version: "0.1.0".into(),
            hostname: Some("desk".into()),
            sync_mode: "api".into(),
        })
        .await
        .unwrap();
    assert_eq!(d.device_id, "uuid-1");
    let body: HashMap<String, Value> = server.received_requests().await.unwrap()[0].body_json().unwrap();
    assert_eq!(body["sync_mode"], "api");
    assert_eq!(body["client"], "romm-desktop");
}

// RomM's auth updates the token's "last seen" rows on every request; two requests arriving
// together race on MariaDB with snapshot isolation and one gets a 500. API calls must therefore
// take turns, including across clones of the client (the app hands a clone to every command).
// Each response is delayed 300 ms, so serial calls take >= 600 ms and parallel ones ~300 ms.
async fn slow_empty_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/platforms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])).set_delay(std::time::Duration::from_millis(300)))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn api_calls_take_turns() {
    let server = slow_empty_server().await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let started = std::time::Instant::now();
    let (a, b) = tokio::join!(c.platforms(), c.platforms());
    a.unwrap();
    b.unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_millis(580), "requests overlapped: {:?}", started.elapsed());
}

#[tokio::test]
async fn clones_share_the_same_turn_order() {
    let server = slow_empty_server().await;
    let c = RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap();
    let other = c.clone();
    let started = std::time::Instant::now();
    let (a, b) = tokio::join!(c.platforms(), other.platforms());
    a.unwrap();
    b.unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_millis(580), "clones overlapped: {:?}", started.elapsed());
}

// ---- RomM's auth step can fail a request that did nothing wrong ---------------------------------
//
// With MariaDB's snapshot isolation, two requests on one client token that arrive together can race
// to update `client_tokens.last_used_at`; the loser gets an HTTP 500 ("Record has changed since last
// read in table 'client_tokens'") before its handler has run at all. Calls that are safe to make
// twice are therefore repeated; nothing that could be stored twice ever is.

fn authed(server: &MockServer) -> RommClient {
    RommClient::new(&server.uri(), Some("rmm_t".into()), false).unwrap()
}

fn negotiate_req() -> romm_core::api::types::NegotiateRequest {
    romm_core::api::types::NegotiateRequest { device_id: "dev".into(), saves: vec![], rom_ids: vec![969], restore_unlisted: false, emulators: None }
}

/// The 500 RomM sent (its body is just this text, so nothing else tells the cause apart).
fn glitch() -> ResponseTemplate {
    ResponseTemplate::new(500).set_body_string("Internal Server Error")
}

async fn count(server: &MockServer, m: &str, p: &str) -> usize {
    server.received_requests().await.unwrap().iter().filter(|r| r.method.as_str() == m && r.url.path() == p).count()
}

#[tokio::test]
async fn a_negotiate_that_hits_the_auth_race_is_simply_made_again() {
    let server = MockServer::start().await;
    // What the log showed: a 500 at 20:45:18, though the same call had worked at 20:43:35.
    Mock::given(method("POST")).and(path("/api/sync/negotiate")).respond_with(glitch()).up_to_n_times(1).mount(&server).await;
    Mock::given(method("POST"))
        .and(path("/api/sync/negotiate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"session_id": 397, "operations": []})))
        .mount(&server)
        .await;

    let r = authed(&server).negotiate(&negotiate_req()).await.expect("the second attempt succeeds, so the sync does");
    assert_eq!(r.session_id, 397);
    assert_eq!(count(&server, "POST", "/api/sync/negotiate").await, 2);
}

#[tokio::test]
async fn reads_and_the_other_sync_calls_are_retried_too() {
    let server = MockServer::start().await;
    for (m, p, body) in [
        ("GET", "/api/users/me", json!({"id": 1, "username": "u", "role": "admin", "ra_user_id": null})),
        ("POST", "/api/devices", json!({"id": "d", "name": "n", "client": "c"})),
        ("POST", "/api/sync/sessions/5/complete", json!({})),
    ] {
        Mock::given(method(m)).and(path(p)).respond_with(glitch()).up_to_n_times(1).mount(&server).await;
        Mock::given(method(m)).and(path(p)).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&server).await;
    }
    let c = authed(&server);
    let _ = c.me().await; // shapes vary between RomM versions; what matters is that a second request was made
    assert_eq!(count(&server, "GET", "/api/users/me").await, 2, "a read is retried");
    c.complete_session(5, &romm_core::api::types::CompleteRequest { operations_completed: 0, operations_failed: 0, play_sessions: vec![] }).await.unwrap();
    assert_eq!(count(&server, "POST", "/api/sync/sessions/5/complete").await, 2, "completing the session is retried");
}

#[tokio::test]
async fn a_server_that_keeps_failing_is_given_up_on_after_three_tries() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/sync/negotiate")).respond_with(glitch()).mount(&server).await;
    let started = std::time::Instant::now();
    let e = authed(&server).negotiate(&negotiate_req()).await.unwrap_err();
    assert_eq!(e.status(), Some(500), "the real status still reaches the caller: {e}");
    assert_eq!(count(&server, "POST", "/api/sync/negotiate").await, 3, "one try and two retries, no more");
    assert!(started.elapsed() < std::time::Duration::from_secs(3), "and it does not stall the app");
}

#[tokio::test]
async fn an_answer_that_is_not_a_glitch_is_never_retried() {
    for status in [400u16, 401, 403, 404, 409, 422] {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/api/sync/negotiate")).respond_with(ResponseTemplate::new(status).set_body_string("no")).mount(&server).await;
        let e = authed(&server).negotiate(&negotiate_req()).await.unwrap_err();
        assert_eq!(e.status(), Some(status));
        assert_eq!(count(&server, "POST", "/api/sync/negotiate").await, 1, "{status} is an answer, not a glitch");
    }
}

#[tokio::test]
async fn an_upload_is_never_repeated_because_it_could_be_stored_twice() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/saves")).respond_with(glitch()).mount(&server).await;
    Mock::given(method("PUT")).and(path("/api/saves/9")).respond_with(glitch()).mount(&server).await;
    let c = authed(&server);
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };
    assert_eq!(c.upload_save(&p, vec![1, 2, 3]).await.unwrap_err().status(), Some(500));
    assert_eq!(c.replace_save(9, &p, vec![1, 2, 3]).await.unwrap_err().status(), Some(500));
    assert_eq!(count(&server, "POST", "/api/saves").await, 1, "one attempt: the first might have been stored");
    assert_eq!(count(&server, "PUT", "/api/saves/9").await, 1);
}

#[tokio::test]
async fn a_slow_retry_never_overlaps_the_next_request() {
    // The turn-taking lock is held per attempt, not across the wait, so a retry does not freeze other
    // calls, and two calls never reach RomM's auth together.
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(glitch()).up_to_n_times(1).mount(&server).await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    let c = authed(&server);
    let (a, b) = tokio::join!(c.heartbeat(), c.heartbeat());
    assert!(a.is_ok() && b.is_ok(), "{a:?} {b:?}");
}

// ---- the desktop app and the CLI share one token, in two processes -------------------------------

/// Records when each request reaches the server, and answers slowly, so that two requests that
/// were sent together show up as arriving together.
#[derive(Clone, Default)]
struct Arrivals(std::sync::Arc<std::sync::Mutex<Vec<std::time::Instant>>>);

impl wiremock::Respond for Arrivals {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        self.0.lock().unwrap().push(std::time::Instant::now());
        ResponseTemplate::new(200).set_body_json(json!({})).set_delay(std::time::Duration::from_millis(300))
    }
}

async fn two_programs_call_at_once(server: &MockServer, lock: Option<&std::path::Path>) -> std::time::Duration {
    let arrivals = Arrivals::default();
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(arrivals.clone()).mount(server).await;
    // Two separate clients: each has its own in-process lock, exactly as the app and the CLI do.
    let make = || {
        let c = authed(server);
        match lock {
            Some(p) => c.with_process_lock(p),
            None => c,
        }
    };
    let (a, b) = (make(), make());
    let (ra, rb) = tokio::join!(a.heartbeat(), b.heartbeat());
    assert!(ra.is_ok() && rb.is_ok(), "{ra:?} {rb:?}");
    let t = arrivals.0.lock().unwrap().clone();
    assert_eq!(t.len(), 2);
    t[1].duration_since(t[0])
}

#[tokio::test]
async fn two_programs_sharing_a_lock_file_reach_the_server_one_after_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let gap = two_programs_call_at_once(&MockServer::start().await, Some(&dir.path().join("api.lock"))).await;
    assert!(gap >= std::time::Duration::from_millis(250), "the second waited for the first's response: {gap:?}");
}

#[tokio::test]
async fn without_a_shared_lock_two_programs_do_arrive_together() {
    // The control: this is the collision that made RomM answer 500, and what the test above rules out.
    let gap = two_programs_call_at_once(&MockServer::start().await, None).await;
    assert!(gap < std::time::Duration::from_millis(150), "{gap:?}");
}

#[tokio::test]
async fn a_lock_file_that_cannot_be_used_never_holds_a_request_up() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_dir = dir.path().join("file");
    std::fs::write(&not_a_dir, b"x").unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    let started = std::time::Instant::now();
    // A "folder" that is really a file, so the lock file cannot be created.
    authed(&server).with_process_lock(not_a_dir.join("api.lock")).heartbeat().await.expect("the request goes ahead without the lock");
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_lock_that_is_never_let_go_only_delays_a_request_a_little() {
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("api.lock");
    // Some other program holds it for good (it hung, say).
    let held = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&lock).unwrap();
    held.lock().unwrap();

    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    let started = std::time::Instant::now();
    authed(&server).with_process_lock(&lock).with_process_lock_wait(std::time::Duration::from_millis(300)).heartbeat().await.expect("goes ahead after waiting its turn");
    let took = started.elapsed();
    assert!(took >= std::time::Duration::from_millis(280) && took < std::time::Duration::from_secs(3), "{took:?}");
    drop(held);
}

#[tokio::test]
async fn the_lock_is_free_again_as_soon_as_a_request_has_its_headers() {
    // Not held across the body: a second request is not kept waiting for a long download.
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("api.lock");
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    let c = authed(&server).with_process_lock(&lock);
    c.heartbeat().await.unwrap();
    let probe = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
    // Look for a moment, not once: a process another test is starting (the two-real-processes tests do)
    // holds a copy of every file this one has open until it execs, and a lock lives as long as any copy
    // does. Held "for good" is what this rules out, and that still fails after the wait.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match probe.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e) => panic!("nothing is still holding the lock after the call returns: {e:?}"),
        }
    }
}

// ---- two real processes ------------------------------------------------------------------------

/// Not a test of its own: the body the child processes below run (they start this binary with `--ignored`).
/// Ignored so that a normal run does not count it as a test that passed; run on its own, without the
/// variables the parents set, it fails rather than quietly doing nothing.
#[tokio::test]
#[ignore = "the body the two_real_processes_* tests run in child processes, not a test of its own"]
async fn child_process_makes_a_call() {
    let (Ok(url), Ok(start_at)) = (std::env::var("ROMM_TEST_URL"), std::env::var("ROMM_TEST_START_AT_MS")) else {
        panic!("child_process_makes_a_call is run by the two_real_processes_* tests, which set ROMM_TEST_URL and ROMM_TEST_START_AT_MS")
    };
    let client = RommClient::new(&url, Some("rmm_t".into()), false).unwrap();
    let client = match std::env::var("ROMM_TEST_LOCK") {
        Ok(p) if !p.is_empty() => client.with_process_lock(p),
        _ => client,
    };
    // Everyone starts together, however long each process took to come up.
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(start_at.parse().unwrap());
    if let Ok(wait) = at.duration_since(std::time::SystemTime::now()) {
        tokio::time::sleep(wait).await;
    }
    client.heartbeat().await.expect("the call succeeds");
}

async fn two_real_processes_call_at_once(lock: Option<&std::path::Path>) -> std::time::Duration {
    let server = MockServer::start().await;
    let arrivals = Arrivals::default();
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(arrivals.clone()).mount(&server).await;
    let start_at = (std::time::SystemTime::now() + std::time::Duration::from_millis(1500)).duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let me = std::env::current_exe().unwrap();
    let spawn = || {
        let mut c = std::process::Command::new(&me);
        c.args(["--ignored", "--exact", "child_process_makes_a_call", "--test-threads=1"])
            .env("ROMM_TEST_URL", server.uri())
            .env("ROMM_TEST_START_AT_MS", start_at.to_string())
            .env("ROMM_TEST_LOCK", lock.map(|p| p.as_os_str().to_owned()).unwrap_or_default())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        c.spawn().expect("a child process starts")
    };
    let (mut a, mut b) = (spawn(), spawn());
    let (sa, sb) = tokio::task::spawn_blocking(move || (a.wait().unwrap(), b.wait().unwrap())).await.unwrap();
    assert!(sa.success() && sb.success(), "both processes made their call: {sa:?} {sb:?}");
    let t = arrivals.0.lock().unwrap().clone();
    assert_eq!(t.len(), 2, "each process sent exactly one request");
    t[1].duration_since(t[0])
}

#[tokio::test]
async fn two_real_processes_sharing_the_lock_file_take_turns() {
    let dir = tempfile::tempdir().unwrap();
    let gap = two_real_processes_call_at_once(Some(&dir.path().join("api.lock"))).await;
    assert!(gap >= std::time::Duration::from_millis(250), "the second process waited for the first's response: {gap:?}");
}

#[tokio::test]
async fn two_real_processes_without_it_collide_which_is_what_romm_choked_on() {
    let gap = two_real_processes_call_at_once(None).await;
    assert!(gap < std::time::Duration::from_millis(200), "{gap:?}");
}

// ---- a server that stops answering must not stop everything else --------------------------------

fn save_stored() -> Value {
    json!({"id": 1, "rom_id": 1, "file_name": "a.zip", "file_size_bytes": 3, "emulator": null, "slot": null, "content_hash": null})
}

#[tokio::test]
async fn a_server_that_never_answers_fails_the_call_instead_of_waiting_for_ever() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/platforms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])).set_delay(std::time::Duration::from_secs(30)))
        .mount(&server)
        .await;
    let c = authed(&server).with_header_wait(std::time::Duration::from_millis(300));
    let started = std::time::Instant::now();
    let err = c.platforms().await.unwrap_err();
    assert!(err.to_string().contains("did not answer"), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "gave up after {:?}", started.elapsed());
}

#[tokio::test]
async fn a_stalled_call_does_not_keep_the_next_one_waiting_for_its_turn() {
    // The turn is held while waiting for headers. Unbounded, one dead request froze all the rest.
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/platforms")).respond_with(ResponseTemplate::new(200).set_body_json(json!([])).set_delay(std::time::Duration::from_secs(30))).mount(&server).await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    let c = authed(&server).with_header_wait(std::time::Duration::from_millis(400));
    let stalled = { let c = c.clone(); tokio::spawn(async move { c.platforms().await }) };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    c.heartbeat().await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(3), "waited {:?}", started.elapsed());
    assert!(stalled.await.unwrap().is_err());
}

#[tokio::test]
async fn pairing_with_a_server_that_never_answers_fails_too() {
    // `exchange_pair_code` has no client to configure, so check the shared path another way: a
    // refused connection returns at once and does not hang (the connect timeout bounds the rest).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let started = std::time::Instant::now();
    assert!(RommClient::exchange_pair_code(&format!("http://{addr}"), "12345678", false).await.is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
}

#[tokio::test]
async fn an_upload_gives_up_its_turn_while_the_body_is_still_going_out() {
    // The server takes 1.5 s over the upload. Another call made meanwhile must not wait for all of
    // it: it only has to come after the upload has *started* (when RomM's auth runs).
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/saves")).respond_with(ResponseTemplate::new(200).set_body_json(save_stored()).set_delay(std::time::Duration::from_millis(1500))).mount(&server).await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
    let c = authed(&server).with_upload_turn(std::time::Duration::from_millis(100));
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };
    let upload = { let (c, p) = (c.clone(), p.clone()); tokio::spawn(async move { c.upload_save(&p, vec![1, 2, 3]).await }) };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let started = std::time::Instant::now();
    c.heartbeat().await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_millis(900), "the call waited {:?} for the upload", started.elapsed());
    upload.await.unwrap().expect("the upload itself still completes");
}

/// `read_timeout` is, in `reqwest`, the time to the response *headers* as well as between body reads,
/// and an upload's headers come only after its whole body has gone out and the server has dealt with
/// it. So the client-wide read timeout (60 s in the app) used to cut off any upload that took longer
/// than that, however steadily it was moving, and made the size-scaled `upload_limit` meaningless.
#[tokio::test]
async fn an_upload_may_outlast_the_read_timeout_that_ordinary_calls_have() {
    let server = MockServer::start().await;
    let slow = std::time::Duration::from_millis(1200);
    Mock::given(method("POST")).and(path("/api/saves")).respond_with(ResponseTemplate::new(200).set_body_json(save_stored()).set_delay(slow)).mount(&server).await;
    Mock::given(method("PUT")).and(path("/api/saves/9")).respond_with(ResponseTemplate::new(200).set_body_json(save_stored()).set_delay(slow)).mount(&server).await;
    Mock::given(method("POST")).and(path("/api/snapshots")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 1})).set_delay(slow)).mount(&server).await;
    let c = authed(&server).with_read_timeout(std::time::Duration::from_millis(300)).unwrap();
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };

    c.upload_save(&p, vec![1, 2, 3]).await.expect("a new save may take longer than the read timeout");
    c.replace_save(9, &p, vec![1, 2, 3]).await.expect("a replaced save may take longer than the read timeout");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("a.state");
    std::fs::write(&state, b"state").unwrap();
    Mock::given(method("POST")).and(path("/api/states")).respond_with(ResponseTemplate::new(200).set_body_json(state_stored()).set_delay(slow)).mount(&server).await;
    c.upload_state(1, "retroarch", None, "a.state", &state, None, None).await.expect("a state may take longer than the read timeout");
    let manifest = romm_core::api::types::Manifest {
        rom_file_id: 70,
        channel_id: "chan-1".into(),
        label: None,
        expected_current_id: None,
        parent_snapshot_id: None,
        save: romm_core::api::types::ManifestSave { hash: "h".into(), shape: "SINGLE".into(), format: "native".into() },
        is_hardcore: false,
        approve_hardcore_downgrade: false,
        emulator: None,
        emulator_version: None,
        core: None,
        core_version: None,
    };
    c.push_snapshot("dev-1", &manifest, Some(("a.srm".into(), vec![1, 2, 3]))).await.expect("a snapshot push may take longer than the read timeout");
}

fn state_stored() -> Value {
    json!({"id": 1, "rom_id": 1, "file_name": "a.state", "file_size_bytes": 5, "emulator": "retroarch", "content_hash": null})
}

#[tokio::test]
async fn the_read_timeout_still_applies_to_ordinary_calls() {
    // The upload exemption above must not loosen anything else: a server that goes quiet fails a
    // plain call at the read timeout rather than holding it for the (much longer) upload limit.
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({})).set_delay(std::time::Duration::from_millis(1200))).mount(&server).await;
    let c = authed(&server).with_read_timeout(std::time::Duration::from_millis(300)).unwrap();
    let started = std::time::Instant::now();
    assert!(c.heartbeat().await.is_err());
    assert!(started.elapsed() < std::time::Duration::from_millis(1000), "took {:?}", started.elapsed());
}

#[tokio::test]
async fn an_upload_still_takes_its_turn_at_the_start() {
    // Releasing early must not mean not queueing: while another call is waiting for headers, an
    // upload does not start (two requests reaching RomM's auth together is the 500 the gate prevents).
    let server = slow_empty_server().await; // /api/platforms answers after 300 ms
    Mock::given(method("POST")).and(path("/api/saves")).respond_with(ResponseTemplate::new(200).set_body_json(save_stored())).mount(&server).await;
    let c = authed(&server);
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };
    let started = std::time::Instant::now();
    let (a, b) = tokio::join!(c.platforms(), async {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        c.upload_save(&p, vec![1]).await
    });
    a.unwrap();
    b.unwrap();
    let reqs = server.received_requests().await.unwrap();
    let upload_at = reqs.iter().position(|r| r.url.path() == "/api/saves").unwrap();
    let platforms_at = reqs.iter().position(|r| r.url.path() == "/api/platforms").unwrap();
    assert!(platforms_at < upload_at);
    assert!(started.elapsed() >= std::time::Duration::from_millis(290));
}

// ---- a snapshot's save is downloaded from an /api route, so it is an API call like any other ------
//
// `download_path` is `/api/saves/{id}/content?...`. It used to be fetched the way cover art is, which
// goes round the turn-taking and the retry: it could overlap another request's auth step and fail with
// the 500 both exist to prevent, and nothing made it again.

const SAVE_PATH: &str = "/api/saves/50/content";
const SAVE_DOWNLOAD: &str = "/api/saves/50/content?timestamp=t&name=Zelda.srm";

#[tokio::test]
async fn a_snapshot_save_download_takes_its_turn_like_any_other_api_call() {
    let server = slow_empty_server().await;
    Mock::given(method("GET"))
        .and(path(SAVE_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SAVE".to_vec()).set_delay(std::time::Duration::from_millis(300)))
        .mount(&server)
        .await;
    let c = authed(&server);
    let started = std::time::Instant::now();
    let (platforms, bytes) = tokio::join!(c.platforms(), c.download_snapshot_save(SAVE_DOWNLOAD));
    platforms.unwrap();
    assert_eq!(bytes.unwrap(), b"SAVE");
    assert!(started.elapsed() >= std::time::Duration::from_millis(580), "the download overlapped another call: {:?}", started.elapsed());
}

#[tokio::test]
async fn a_snapshot_save_download_that_hits_the_auth_race_is_made_again() {
    let server = MockServer::start().await;
    // The query rides along and the token goes with every attempt.
    Mock::given(method("GET")).and(path(SAVE_PATH)).and(query_param("name", "Zelda.srm")).and(header("authorization", "Bearer rmm_t")).respond_with(glitch()).up_to_n_times(1).mount(&server).await;
    Mock::given(method("GET"))
        .and(path(SAVE_PATH))
        .and(query_param("name", "Zelda.srm"))
        .and(header("authorization", "Bearer rmm_t"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SAVE".to_vec()))
        .mount(&server)
        .await;

    let bytes = authed(&server).download_snapshot_save(SAVE_DOWNLOAD).await.expect("the second attempt succeeds, so the download does");
    assert_eq!(bytes, b"SAVE");
    assert_eq!(count(&server, "GET", SAVE_PATH).await, 2);
}

#[tokio::test]
async fn a_snapshot_save_the_server_refuses_is_an_error_not_an_empty_file() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path(SAVE_PATH)).respond_with(ResponseTemplate::new(404).set_body_string("gone")).mount(&server).await;
    let e = authed(&server).download_snapshot_save(SAVE_DOWNLOAD).await.unwrap_err();
    assert_eq!(e.status(), Some(404), "{e}");
    assert_eq!(count(&server, "GET", SAVE_PATH).await, 1, "a 404 is not a glitch, so it is not repeated");
}

// -- what a heartbeat that can't be read says about the server ---------------------------------------

/// `capabilities()` against a heartbeat that answers `answer`, with nothing known of the server before.
async fn capabilities_after(answer: ResponseTemplate) -> romm_core::Result<romm_core::api::types::Capabilities> {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(answer).mount(&server).await;
    authed(&server).capabilities().await
}

#[tokio::test]
async fn a_heartbeat_that_is_not_a_romm_one_means_an_older_server() {
    // The server answered, with something no RomM heartbeat is: nothing to retry, and older ones are real.
    for answer in [
        ResponseTemplate::new(404),
        ResponseTemplate::new(403).set_body_string("blocked by the proxy"),
        ResponseTemplate::new(200).set_body_string("<html>sign in</html>"),
    ] {
        let c = capabilities_after(answer).await.expect("an answer, even an unfamiliar one, is not an error");
        assert!(!c.snapshots);
    }
}

#[tokio::test]
async fn a_heartbeat_that_gets_no_answer_is_an_error_not_an_older_server() {
    for answer in [ResponseTemplate::new(500), ResponseTemplate::new(503), ResponseTemplate::new(408), ResponseTemplate::new(429)] {
        let status = answer.clone();
        let err = capabilities_after(answer).await.expect_err("a server in trouble says nothing about what it can do");
        assert!(err.status().is_some(), "{status:?} -> {err:?}");
    }
    // No connection at all.
    let nobody = RommClient::new("http://127.0.0.1:1", Some("rmm_t".into()), false).unwrap();
    assert!(nobody.capabilities().await.is_err());
}

#[tokio::test]
async fn a_heartbeat_read_once_is_not_forgotten_when_the_next_one_fails() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"SAVE_SYNC": {}}))).up_to_n_times(1).mount(&server).await;
    let c = authed(&server);
    assert!(c.capabilities().await.unwrap().snapshots);
    // Within the cache's lifetime the server isn't asked again, so a failure after it changes nothing either.
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    assert!(c.capabilities().await.unwrap().snapshots);
    assert_eq!(count(&server, "GET", "/api/heartbeat").await, 1);
}

// ---- the answer to an upload is read with a time limit too ------------------------------------------
//
// Uploads are sent with a client that has no read timeout (see `an_upload_may_outlast_the_read_timeout...`),
// so the body of the answer, read after the headers, had no limit at all: a server that sent the headers and
// then stopped held the sync that was waiting for it for ever.

/// A server that answers each request with `body`, sent in `pieces` with `gap` between them. With
/// `finish: false` it claims more than it sends and then says nothing more, with the connection open.
/// (Not a `MockServer`: that delays a whole response, and what is wanted here is a stop *after* the headers.)
fn drip_server(body: String, pieces: usize, gap: std::time::Duration, finish: bool) -> std::net::SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut sock) = conn else { return };
            let body = body.clone();
            std::thread::spawn(move || {
                // The request's headers; what it carries is of no interest.
                let (mut seen, mut buf) = (Vec::new(), [0u8; 4096]);
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let claimed = if finish { body.len() } else { body.len() + 1000 };
                let _ = write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {claimed}\r\n\r\n");
                for piece in body.as_bytes().chunks(body.len().div_ceil(pieces)) {
                    let _ = sock.write_all(piece);
                    let _ = sock.flush();
                    std::thread::sleep(gap);
                }
                std::thread::sleep(std::time::Duration::from_secs(30)); // the connection stays open
            });
        }
    });
    addr
}

fn manifest() -> romm_core::api::types::Manifest {
    romm_core::api::types::Manifest {
        rom_file_id: 70,
        channel_id: "chan-1".into(),
        label: None,
        expected_current_id: None,
        parent_snapshot_id: None,
        save: romm_core::api::types::ManifestSave { hash: "h".into(), shape: "SINGLE".into(), format: "native".into() },
        is_hardcore: false,
        approve_hardcore_downgrade: false,
        emulator: None,
        emulator_version: None,
        core: None,
        core_version: None,
    }
}

/// Every kind of upload, against `c`: each result, in the order of the calls. A call that has not come back
/// after 5 seconds is reported as `None` instead of being waited for, so that a call with no time limit fails the
/// test and does not hang it.
async fn every_upload(c: &RommClient) -> Vec<Option<romm_core::Result<()>>> {
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("a.state");
    std::fs::write(&state, b"state").unwrap();
    let within = |secs| std::time::Duration::from_secs(secs);
    vec![
        tokio::time::timeout(within(5), c.upload_save(&p, vec![1, 2, 3])).await.ok().map(|r| r.map(drop)),
        tokio::time::timeout(within(5), c.replace_save(9, &p, vec![1, 2, 3])).await.ok().map(|r| r.map(drop)),
        tokio::time::timeout(within(5), c.upload_state(1, "retroarch", None, "a.state", &state, None, None)).await.ok().map(|r| r.map(drop)),
        tokio::time::timeout(within(5), c.push_snapshot("dev-1", &manifest(), Some(("a.srm".into(), vec![1, 2, 3])))).await.ok().map(|r| r.map(drop)),
    ]
}

#[tokio::test]
async fn a_server_that_stops_in_the_middle_of_its_answer_to_an_upload_fails_the_upload_instead_of_hanging() {
    let addr = drip_server(save_stored().to_string(), 1, std::time::Duration::ZERO, false);
    let c = RommClient::new(&format!("http://{addr}"), Some("rmm_t".into()), false).unwrap().with_read_timeout(std::time::Duration::from_millis(300)).unwrap();
    let started = std::time::Instant::now();

    let results = every_upload(&c).await;

    for (i, r) in results.into_iter().enumerate() {
        let r = r.unwrap_or_else(|| panic!("upload {i} was still waiting for the end of the answer after 5 s"));
        let err = r.expect_err("an answer that never ends is not a success").to_string();
        assert!(err.contains("stopped in the middle of its answer"), "upload {i}: {err}");
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(4), "four uploads took {:?}", started.elapsed());
}

#[tokio::test]
async fn an_answer_to_an_upload_that_keeps_coming_is_not_cut_off_however_long_it_takes() {
    // Each wait is shorter than the read timeout, though all of them together are longer: it is going on, not stuck.
    let addr = drip_server(save_stored().to_string(), 5, std::time::Duration::from_millis(150), true);
    let c = RommClient::new(&format!("http://{addr}"), Some("rmm_t".into()), false).unwrap().with_read_timeout(std::time::Duration::from_millis(300)).unwrap();
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };
    let started = std::time::Instant::now();
    let saved = c.upload_save(&p, vec![1, 2, 3]).await.expect("a slow answer that moves is an answer");
    assert_eq!(saved.id, 1);
    assert!(started.elapsed() > std::time::Duration::from_millis(600), "the answer really was slower than the timeout: {:?}", started.elapsed());
}

#[tokio::test]
async fn an_answer_to_an_upload_is_judged_as_before_once_it_has_been_read() {
    // The answer is read in full before it is looked at; a refusal still reaches its caller as a status error with
    // the server's words. (A 200 that is not JSON used to be reported as a network error, "error decoding response
    // body", though the network had done its part; it is now said to be invalid JSON.)
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/saves")).respond_with(ResponseTemplate::new(409).set_body_string("slot taken")).mount(&server).await;
    Mock::given(method("PUT")).and(path("/api/saves/9")).respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>")).mount(&server).await;
    let c = authed(&server);
    let p = romm_core::api::types::UploadParams { rom_id: 1, file_name: "a.zip".into(), ..Default::default() };
    match c.upload_save(&p, vec![1]).await.unwrap_err() {
        romm_core::Error::Status { status, body, .. } => assert_eq!((status, body.as_str()), (409, "slot taken")),
        other => panic!("{other:?}"),
    }
    let err = c.replace_save(9, &p, vec![1]).await.unwrap_err();
    assert!(err.to_string().contains("invalid JSON"), "a 200 that is not JSON is an error, not a save: {err}");
}

#[tokio::test]
async fn a_snapshot_push_the_server_refuses_with_an_error_page_reports_a_bounded_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/snapshots")).respond_with(ResponseTemplate::new(404).set_body_string("é".repeat(600))).mount(&server).await;
    match authed(&server).push_snapshot("dev-1", &manifest(), None).await.unwrap_err() {
        romm_core::Error::Status { status: 404, body, .. } => assert_eq!(body, "é".repeat(500), "the first 500 characters"),
        other => panic!("{other:?}"),
    }
}

// ---- play time is not repeated ---------------------------------------------------------------------

#[tokio::test]
async fn play_time_is_reported_once_because_a_second_report_could_count_it_twice() {
    // `send_retrying` is for calls that are safe to make twice. This one is not: a 502 or a 504 can come from
    // a proxy after RomM took the report, and nothing in it tells the repeat from a new session.
    let play = romm_core::api::types::PlaySession {
        rom_id: 1,
        save_slot: None,
        start_time: "2026-01-09T14:00:00Z".into(),
        end_time: "2026-01-09T14:30:00Z".into(),
        duration_ms: 1_800_000,
    };
    for status in [500u16, 502, 503, 504] {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/api/play-sessions")).respond_with(ResponseTemplate::new(status).set_body_string("Bad Gateway")).mount(&server).await;
        let err = authed(&server).ingest_play_sessions("dev-1", std::slice::from_ref(&play)).await.unwrap_err();
        assert_eq!(err.status(), Some(status), "the real status reaches the caller: {err}");
        assert_eq!(count(&server, "POST", "/api/play-sessions").await, 1, "{status}: one attempt, not three");
    }
}

#[tokio::test]
async fn play_time_that_the_server_takes_is_sent_as_documented() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/play-sessions")).respond_with(ResponseTemplate::new(201).set_body_json(json!({}))).mount(&server).await;
    let play = romm_core::api::types::PlaySession {
        rom_id: 7,
        save_slot: Some("autosave".into()),
        start_time: "2026-01-09T14:00:00Z".into(),
        end_time: "2026-01-09T14:30:00Z".into(),
        duration_ms: 1_800_000,
    };
    authed(&server).ingest_play_sessions("dev-1", &[play]).await.unwrap();
    let body: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
    assert_eq!(body["device_id"], "dev-1");
    assert_eq!(body["sessions"][0]["rom_id"], 7);
    assert_eq!(body["sessions"][0]["duration_ms"], 1_800_000);
}
