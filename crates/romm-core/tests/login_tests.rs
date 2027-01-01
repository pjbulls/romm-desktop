use romm_core::api::{RommClient, CLIENT_SLUG, OPTIONAL_SCOPES, REQUIRED_SCOPES};
use romm_core::config::{default_device_name, register_device, AppDirs, Config};
use romm_core::login::{connect, sign_out, Connected, Credentials};
use romm_core::state::{LocalRom, State};
use romm_core::token_store::read_token;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(s: &MockServer) -> RommClient {
    RommClient::new(&s.uri(), Some("rmm_t".into()), false).unwrap()
}

async fn registered_body(server: &MockServer) -> Value {
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "one registration, no retries");
    serde_json::from_slice(&reqs[0].body).unwrap()
}

#[tokio::test]
async fn the_device_is_registered_as_this_client_with_the_name_the_user_chose() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/devices"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"device_id": "dev-123", "name": "Steam Deck"}))).mount(&server).await;

    let id = register_device(&client(&server), Some("Steam Deck")).await.unwrap();

    assert_eq!(id, "dev-123");
    let body = registered_body(&server).await;
    assert_eq!(body["name"], "Steam Deck");
    assert_eq!(body["client"], CLIENT_SLUG);
    assert_eq!(body["client_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["platform"], std::env::consts::OS);
    assert_eq!(body["sync_mode"], "api");
}

#[tokio::test]
async fn with_no_name_chosen_the_device_is_named_after_the_machine() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/devices"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"device_id": "dev-9"}))).mount(&server).await;

    register_device(&client(&server), None).await.unwrap();

    assert_eq!(registered_body(&server).await["name"], default_device_name().as_str());
}

#[tokio::test]
async fn a_refused_registration_points_at_the_scope_that_is_probably_missing() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/devices")).respond_with(ResponseTemplate::new(403)).mount(&server).await;

    let err = register_device(&client(&server), None).await.unwrap_err().to_string();

    assert!(err.contains("devices.write"), "{err}");
}

#[test]
fn the_scopes_the_docs_the_login_form_and_the_fake_server_list_are_the_ones_required() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let readme = std::fs::read_to_string(root.join("README.md")).expect("README.md");
    let login = std::fs::read_to_string(root.join("app/src/components/Login.tsx")).expect("Login.tsx");
    let fake = std::fs::read_to_string(root.join("tests/fake_romm.py")).expect("tests/fake_romm.py");
    // However the README lays its Server section out (a table, a list), the scopes it names in code
    // spans must be exactly the ones the app asks for plus the optional ones: none missing, none stale.
    let server = readme.split("### Server").nth(1).and_then(|s| s.split("\n### ").next()).expect("a `### Server` section in README.md");
    let mut documented: Vec<&str> = server.split('`').skip(1).step_by(2).flat_map(str::split_whitespace).filter(|t| t.contains('.') && t.chars().all(|c| c.is_ascii_lowercase() || c == '.')).collect();
    documented.sort_unstable();
    documented.dedup();
    let mut expected: Vec<&str> = REQUIRED_SCOPES.iter().chain(OPTIONAL_SCOPES).copied().collect();
    expected.sort_unstable();
    assert_eq!(documented, expected, "README.md's Server section names different scopes than REQUIRED_SCOPES and OPTIONAL_SCOPES");
    assert!(login.contains(&format!("{}.", REQUIRED_SCOPES.join(", "))), "Login.tsx lists different scopes than REQUIRED_SCOPES");
    for o in OPTIONAL_SCOPES {
        assert!(readme.contains(&format!("`{o}` is optional")), "README.md does not say that {o} is optional");
        assert!(login.contains(&format!("Optionally {o},")), "Login.tsx does not mention the optional scope {o}");
    }
    let line = fake.lines().find(|l| l.starts_with("SCOPES = [")).expect("a `SCOPES = [...]` line in tests/fake_romm.py");
    let listed: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
    assert_eq!(listed, REQUIRED_SCOPES, "tests/fake_romm.py lists different scopes than REQUIRED_SCOPES");
}

fn exchange_ok(scopes: &[&str]) -> Mock {
    Mock::given(method("POST"))
        .and(path("/api/client-tokens/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1, "name": "desktop", "scopes": scopes, "user_id": 1, "raw_token": "rmm_abc", "device_id": null
        })))
}

fn platforms_ok(token: &str) -> Mock {
    Mock::given(method("GET")).and(path("/api/platforms")).and(header("authorization", format!("Bearer {token}").as_str())).respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
}

#[tokio::test]
async fn pairing_trades_the_code_proves_the_token_and_says_what_it_lacks() {
    let server = MockServer::start().await;
    exchange_ok(&["roms.read", "assets.write"]).mount(&server).await;
    platforms_ok("rmm_abc").mount(&server).await;

    let c = connect(&server.uri(), Credentials::PairCode("1234-5678"), false).await.unwrap();

    assert_eq!(c.token, "rmm_abc");
    assert!(c.missing_scopes.contains(&"platforms.read") && !c.missing_scopes.contains(&"roms.read"), "{:?}", c.missing_scopes);
    let warning = c.scope_warning().expect("a token that lacks scopes is warned about");
    assert!(warning.contains("platforms.read") && warning.contains("Client API Tokens"), "{warning}");
    let sent = server.received_requests().await.unwrap()[0].body_json::<Value>().unwrap();
    assert_eq!(sent, json!({"code": "12345678"}));
}

#[test]
fn the_scope_warning_says_what_each_missing_scope_is_for() {
    let w = connected_to("https://romm.example.com", vec!["firmware.read", "roms.user.write"]).scope_warning().unwrap();
    assert!(w.contains("firmware.read (for downloading BIOS files)") && w.contains("roms.user.write (for recording play time)"), "{w}");
    assert!(w.contains("missing scopes") && w.contains("Client API Tokens"), "{w}");
}

#[tokio::test]
async fn a_token_with_every_scope_gets_no_warning() {
    let server = MockServer::start().await;
    exchange_ok(REQUIRED_SCOPES).mount(&server).await;
    platforms_ok("rmm_abc").mount(&server).await;
    let c = connect(&server.uri(), Credentials::PairCode("12345678"), false).await.unwrap();
    assert!(c.missing_scopes.is_empty() && c.scope_warning().is_none());
}

#[tokio::test]
async fn a_typed_token_is_trimmed_and_its_scopes_are_not_known() {
    let server = MockServer::start().await;
    platforms_ok("rmm_typed").mount(&server).await;
    let c = connect(&server.uri(), Credentials::Token("  rmm_typed \n"), false).await.unwrap();
    assert_eq!(c.token, "rmm_typed");
    assert!(c.scope_warning().is_none(), "nothing is known about a typed token's scopes");
}

#[tokio::test]
async fn an_unknown_pairing_code_is_explained() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/client-tokens/exchange")).respond_with(ResponseTemplate::new(404).set_body_json(json!({"detail": "Invalid or expired code"}))).mount(&server).await;
    let err = connect(&server.uri(), Credentials::PairCode("00000000"), false).await.err().expect("should fail");
    assert!(err.to_string().contains("wasn't recognised") && err.to_string().contains("5 minutes"), "{err}");
}

#[tokio::test]
async fn a_refused_request_and_an_unreachable_server_are_told_apart() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/client-tokens/exchange")).respond_with(ResponseTemplate::new(403)).mount(&server).await;
    let err = connect(&server.uri(), Credentials::PairCode("12345678"), false).await.err().unwrap();
    assert!(err.to_string().starts_with("The server refused the request"), "{err}");

    let err = connect("http://127.0.0.1:9", Credentials::PairCode("12345678"), false).await.err().unwrap();
    assert!(err.to_string().starts_with("Couldn't reach the server"), "{err}");
}

#[tokio::test]
async fn a_token_the_server_does_not_accept_is_reported_as_such() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/platforms")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
    let err = connect(&server.uri(), Credentials::Token("rmm_wrong"), false).await.err().unwrap();
    assert!(err.to_string().starts_with("The server accepted the token but listing platforms failed"), "{err}");
}

#[test]
fn exactly_one_of_a_code_and_a_token_is_needed_and_blank_means_not_given() {
    assert_eq!(Credentials::from_inputs(Some("1234"), None).unwrap(), Credentials::PairCode("1234"));
    assert_eq!(Credentials::from_inputs(Some("  "), Some("rmm_t")).unwrap(), Credentials::Token("rmm_t"));
    assert_eq!(Credentials::from_inputs(Some(""), Some("rmm_t")).unwrap(), Credentials::Token("rmm_t"));
    assert!(Credentials::from_inputs(None, None).is_err());
    assert!(Credentials::from_inputs(Some("1234"), Some("rmm_t")).is_err());
    assert!(Credentials::from_inputs(Some(" "), Some(" ")).is_err());
}

fn connected_to(url: &str, missing: Vec<&'static str>) -> Connected {
    Connected { client: RommClient::new(url, Some("t".into()), false).unwrap(), token: "t".into(), missing_scopes: missing }
}

#[test]
fn signing_in_over_plain_http_to_a_public_host_comes_with_a_warning_and_a_local_one_does_not() {
    let w = connected_to("http://romm.example.com", vec![]).warnings();
    assert_eq!(w.len(), 1);
    assert!(w[0].contains("plain http"), "{}", w[0]);
    assert!(connected_to("https://romm.example.com", vec![]).warnings().is_empty());
    assert!(connected_to("http://192.168.1.10:8080", vec![]).warnings().is_empty());
}

#[test]
fn the_scope_warning_and_the_transport_warning_are_both_given_scope_first() {
    let w = connected_to("http://romm.example.com", vec!["assets.write"]).warnings();
    assert_eq!(w.len(), 2);
    assert!(w[0].contains("missing scopes") && w[1].contains("plain http"));
}

fn dirs(root: &std::path::Path) -> AppDirs {
    AppDirs { config_dir: root.join("config"), data_dir: root.join("data"), keychain: false }
}

#[tokio::test]
async fn a_device_is_registered_once_under_its_name_and_remembered_across_restarts() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/devices"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"device_id": "dev-123", "name": "Steam Deck"}))).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.device_name = Some("Steam Deck".into());

    let first = cfg.ensure_device_id(&dirs(t.path()), &client(&server)).await.unwrap();
    let second = cfg.ensure_device_id(&dirs(t.path()), &client(&server)).await.unwrap();

    assert_eq!((first.as_str(), second.as_str()), ("dev-123", "dev-123"));
    assert_eq!(registered_body(&server).await["name"], "Steam Deck", "one request, under the chosen name");
    assert_eq!(Config::load(&dirs(t.path())).unwrap().device_id.as_deref(), Some("dev-123"), "a restart finds it saved");
}

#[tokio::test]
async fn a_device_that_already_has_an_id_is_not_registered_again() {
    let server = MockServer::start().await; // nothing mounted: any request would be a 404
    let t = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.device_id = Some("dev-known".into());

    assert_eq!(cfg.ensure_device_id(&dirs(t.path()), &client(&server)).await.unwrap(), "dev-known");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_registration_the_server_refuses_keeps_nothing_and_says_what_to_check() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/api/devices")).respond_with(ResponseTemplate::new(403)).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();

    let err = cfg.ensure_device_id(&dirs(t.path()), &client(&server)).await.unwrap_err().to_string();

    assert!(err.contains("devices.write"), "{err}");
    assert_eq!(cfg.device_id, None);
    assert!(!dirs(t.path()).config_file().exists(), "nothing was saved");
}

fn installed_game() -> LocalRom {
    LocalRom { rom_id: 1, name: "Game".into(), platform_slug: "psp".into(), path: "/roms/psp/g.iso".into(), root: None, launch_path: "/roms/psp/g.iso".into(), stem: "g".into(), cover_path: None, identity: None }
}

#[test]
fn a_sign_in_keeps_the_token_moves_the_records_and_points_the_configuration_at_the_server() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let mut cfg = Config::default();
    cfg.server_url = Some("http://old.example:8080".into());
    cfg.device_id = Some("dev-old".into());
    let mut state = State::default();
    state.server = Some("http://old.example:8080".into());
    state.roms.insert(1, installed_game());
    state.save(&d.state_file()).unwrap();

    let c = connected_to("http://192.168.1.10:8080", vec!["assets.write"]);
    let done = c.commit(&d, &mut cfg, Some(&mut state), true, Some("Steam Deck".into())).unwrap();

    assert_eq!(read_token(&d).unwrap().as_deref(), Some("t"));
    assert_eq!(cfg.server_url.as_deref(), Some("http://192.168.1.10:8080"));
    assert!(cfg.accept_invalid_certs);
    assert_eq!(cfg.device_name.as_deref(), Some("Steam Deck"));
    assert_eq!(cfg.device_id, None, "the device of the old server means nothing to this one");
    assert_eq!(Config::load(&d).unwrap().server_url, cfg.server_url, "and it was saved");
    assert!(state.roms.is_empty() && state.server.as_deref() == Some("http://192.168.1.10:8080"), "another server starts the records afresh");
    assert_eq!(done.notes.len(), 1, "{:?}", done.notes);
    assert!(done.warnings.iter().any(|w| w.contains("assets.write")) && done.warnings.len() == 1, "{:?}", done.warnings);
}

#[test]
fn signing_in_again_to_the_same_server_keeps_the_records() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let mut cfg = Config::default();
    let mut state = State::default();
    state.server = Some("http://192.168.1.10:8080".into());
    state.roms.insert(1, installed_game());

    let done = connected_to("http://192.168.1.10:8080", vec![]).commit(&d, &mut cfg, Some(&mut state), false, None).unwrap();

    assert!(done.notes.is_empty() && state.roms.len() == 1);
}

#[test]
fn a_blank_device_name_is_no_name_whichever_program_signed_in() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    for blank in [Some(String::new()), Some("   ".to_string()), None] {
        let mut cfg = Config::default();
        connected_to("http://192.168.1.10:8080", vec![]).commit(&d, &mut cfg, None, false, blank).unwrap();
        assert_eq!(cfg.device_name, None);
    }
}

#[test]
fn records_that_could_not_be_read_do_not_stop_a_sign_in() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let mut cfg = Config::default();
    let done = connected_to("http://192.168.1.10:8080", vec![]).commit(&d, &mut cfg, None, false, None).unwrap();
    assert!(done.notes.is_empty());
    assert_eq!(cfg.server_url.as_deref(), Some("http://192.168.1.10:8080"));
}

#[test]
fn when_the_token_cannot_be_kept_nothing_else_has_changed() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(d.token_file()).unwrap();
    let mut cfg = Config::default();
    cfg.server_url = Some("http://old.example:8080".into());
    let mut state = State::default();
    state.server = Some("http://old.example:8080".into());
    state.roms.insert(1, installed_game());

    let err = connected_to("http://192.168.1.10:8080", vec![]).commit(&d, &mut cfg, Some(&mut state), false, None);

    assert!(err.is_err());
    assert_eq!(cfg.server_url.as_deref(), Some("http://old.example:8080"), "still signed in to the old server");
    assert!(state.roms.len() == 1 && state.server.as_deref() == Some("http://old.example:8080"), "the old server's records are untouched, not archived");
    assert!(!d.config_file().exists());
}

#[test]
fn signing_out_forgets_the_server_the_device_and_the_token() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let mut cfg = Config::default();
    connected_to("http://192.168.1.10:8080", vec![]).commit(&d, &mut cfg, None, false, None).unwrap();
    cfg.device_id = Some("dev-1".into());
    assert!(read_token(&d).unwrap().is_some());

    let warning = sign_out(&d, &mut cfg).unwrap();

    assert_eq!(warning, None);
    assert!(read_token(&d).unwrap().is_none());
    let back = Config::load(&d).unwrap();
    assert!(back.server_url.is_none() && back.device_id.is_none(), "saved");
}

#[test]
fn a_token_that_cannot_be_removed_is_a_warning_and_the_configuration_is_signed_out_all_the_same() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let mut cfg = Config::default();
    cfg.server_url = Some("http://192.168.1.10:8080".into());
    std::fs::create_dir_all(d.token_file()).unwrap();
    std::fs::write(d.token_file().join("x"), b"x").unwrap();

    let warning = sign_out(&d, &mut cfg).unwrap().expect("a token that is still there is said so");

    assert!(warning.contains("revoke the token in RomM"), "{warning}");
    assert!(cfg.server_url.is_none() && Config::load(&d).unwrap().server_url.is_none());
}

async fn paired_without_devices_read(heartbeat: ResponseTemplate) -> Connected {
    let server = MockServer::start().await;
    let granted: Vec<&str> = REQUIRED_SCOPES.iter().copied().filter(|s| *s != "devices.read").collect();
    exchange_ok(&granted).mount(&server).await;
    platforms_ok("rmm_abc").mount(&server).await;
    Mock::given(method("GET")).and(path("/api/heartbeat")).respond_with(heartbeat).mount(&server).await;
    connect(&server.uri(), Credentials::PairCode("12345678"), false).await.unwrap()
}

#[tokio::test]
async fn a_server_with_snapshot_sync_does_not_need_devices_read() {
    let c = paired_without_devices_read(ResponseTemplate::new(200).set_body_json(json!({"SAVE_SYNC": {}}))).await;
    assert!(c.scope_warning().is_none(), "{:?}", c.scope_warning());
}

#[tokio::test]
async fn an_older_server_still_needs_devices_read() {
    let c = paired_without_devices_read(ResponseTemplate::new(200).set_body_json(json!({"SYSTEM": {}}))).await;
    assert_eq!(c.missing_scopes, ["devices.read"]);
}
