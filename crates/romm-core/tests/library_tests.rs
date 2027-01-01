use std::io::Write;

use romm_core::api::types::{Platform, Rom};
use romm_core::api::RommClient;
use romm_core::config::Config;
use romm_core::library::{extract_zip, install_bios, install_platform_bios, install_rom, BiosStatus};
use romm_core::paths::{Os, PathCtx};
use romm_core::resolve::Resolver;
use romm_core::saves::md5_bytes;
use serde_json::json;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(s: &MockServer) -> RommClient {
    RommClient::new(&s.uri(), Some("rmm_t".into()), false).unwrap()
}

#[tokio::test]
async fn single_file_rom_installs_into_platform_folder_and_is_not_redownloaded() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms/7/content/Zelda.sfc"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ROMDATA".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let rom: Rom = serde_json::from_value(json!({
        "id": 7, "name": "Zelda", "fs_name": "Zelda.sfc", "fs_name_no_ext": "Zelda", "fs_size_bytes": 7,
        "platform_id": 3, "platform_slug": "snes", "platform_fs_slug": "snes"
    })).unwrap();
    let t = tempfile::tempdir().unwrap();
    let c = client(&server);
    let a = install_rom(&c, &rom, t.path(), &mut |_, _| {}).await.unwrap();
    assert_eq!(a.launch_path, t.path().join("snes/Zelda.sfc"));
    assert_eq!(a.stem, "Zelda");
    assert_eq!(std::fs::read(&a.launch_path).unwrap(), b"ROMDATA");
    install_rom(&c, &rom, t.path(), &mut |_, _| {}).await.unwrap();
}

#[tokio::test]
async fn zipped_single_file_rom_stays_zipped() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms/8/content/pacman.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PK\x03\x04arcade".to_vec()))
        .mount(&server)
        .await;
    let rom: Rom = serde_json::from_value(json!({
        "id": 8, "fs_name": "pacman.zip", "fs_name_no_ext": "pacman", "platform_id": 1,
        "platform_slug": "arcade", "platform_fs_slug": "arcade", "has_multiple_files": false
    })).unwrap();
    let t = tempfile::tempdir().unwrap();
    let l = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();
    assert!(l.launch_path.ends_with("arcade/pacman.zip") && l.launch_path.is_file());
}

#[tokio::test]
async fn multi_disc_rom_is_extracted_and_launches_the_playlist() {
    let mut zw = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (n, d) in [("FF7.m3u", "d1.cue\nd2.cue\n"), ("d1.cue", "cue1"), ("d1.bin", "bin1"), ("d2.cue", "cue2"), ("d2.bin", "bin2")] {
        zw.start_file(n, o).unwrap();
        zw.write_all(d.as_bytes()).unwrap();
    }
    let zip_bytes = zw.finish().unwrap().into_inner();

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/roms/9/content/Final%20Fantasy%20VII"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
        .mount(&server)
        .await;
    let rom: Rom = serde_json::from_value(json!({
        "id": 9, "name": "Final Fantasy VII", "fs_name": "Final Fantasy VII", "fs_name_no_ext": "Final Fantasy VII",
        "platform_id": 5, "platform_slug": "psx", "platform_fs_slug": "psx", "has_multiple_files": true,
        "files": [{"id": 11, "rom_id": 9, "file_name": "d1.cue"}, {"id": 12, "rom_id": 9, "file_name": "d2.cue"}]
    })).unwrap();
    let t = tempfile::tempdir().unwrap();
    let l = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();
    assert_eq!(l.launch_path, t.path().join("psx/Final Fantasy VII/FF7.m3u"));
    assert_eq!(l.stem, "FF7");
    assert!(t.path().join("psx/Final Fantasy VII/d2.bin").is_file());
    assert!(!t.path().join("psx/.Final Fantasy VII.download.zip").exists(), "temp zip must be cleaned up");
}

fn psx_platform(md5: &str) -> Platform {
    serde_json::from_value(json!({
        "id": 5, "slug": "psx", "fs_slug": "psx", "name": "PlayStation",
        "firmware": [{"id": 9, "platform_id": 5, "file_name": "scph5501.bin", "md5_hash": md5}]
    })).unwrap()
}

#[tokio::test]
async fn bios_is_verified_and_skipped_when_already_correct() {
    let data = b"BIOSBYTES".to_vec();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/firmware/9/content/scph5501.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(data.clone()))
        .expect(1)
        .mount(&server)
        .await;
    let t = tempfile::tempdir().unwrap();
    let p = psx_platform(&md5_bytes(&data));
    let c = client(&server);
    let r = install_bios(&c, &p, &t.path().join("bios"), &mut |_, _| {}).await.unwrap();
    assert_eq!(r[0].status, BiosStatus::Installed);
    let r = install_bios(&c, &p, &t.path().join("bios"), &mut |_, _| {}).await.unwrap();
    assert_eq!(r[0].status, BiosStatus::AlreadyPresent);
}

#[tokio::test]
async fn corrupt_bios_is_rejected_and_removed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/firmware/9/content/scph5501.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"CORRUPT".to_vec()))
        .mount(&server)
        .await;
    let t = tempfile::tempdir().unwrap();
    let p = psx_platform("490f666e1afb15b7362b406ed1cea246");
    let err = install_bios(&client(&server), &p, &t.path().join("bios"), &mut |_, _| {}).await.unwrap_err();
    assert!(err.to_string().contains("checksum mismatch"), "{err}");
    assert!(!t.path().join("bios/scph5501.bin").exists());
}

fn rom_named(multi: bool, platform_fs_slug: &str, fs_name: &str, fs_name_no_ext: &str) -> Rom {
    serde_json::from_value(json!({
        "id": 21, "name": "Game", "fs_name": fs_name, "fs_name_no_ext": fs_name_no_ext, "fs_size_bytes": 4,
        "platform_id": 5, "platform_slug": "psx", "platform_fs_slug": platform_fs_slug, "has_multiple_files": multi,
        "files": []
    }))
    .unwrap()
}

async fn willing_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_bytes(b"DATA".to_vec())).mount(&server).await;
    server
}

#[tokio::test]
async fn a_platform_or_folder_name_that_leaves_the_rom_folder_is_refused_before_anything_is_fetched_or_written() {
    let victim = tempfile::tempdir().unwrap();
    let elsewhere = victim.path().to_str().unwrap().to_string();
    let cases: Vec<(&str, Rom)> = vec![
        ("an absolute platform folder", rom_named(false, &elsewhere, "Game.iso", "Game")),
        ("a parent platform folder", rom_named(false, "..", "Game.iso", "Game")),
        ("a nested platform folder", rom_named(false, "a/b", "Game.iso", "Game")),
        ("an empty platform folder", rom_named(false, "", "Game.iso", "Game")),
        ("an absolute platform folder, multi-file", rom_named(true, &elsewhere, "Game", "Game")),
        ("an absolute game folder", rom_named(true, "psx", "Game", &elsewhere)),
        ("a parent game folder", rom_named(true, "psx", "Game", "..")),
        ("a climbing game folder", rom_named(true, "psx", "Game", "../../..")),
        ("a nested game folder", rom_named(true, "psx", "Game", "x/y")),
        ("no game folder name at all", rom_named(true, "psx", "", "")),
        ("a game folder that is only the fallback name, and `..`", rom_named(true, "psx", "..", "")),
        ("a ROM file that climbs out of the platform folder", rom_named(false, "psx", "../../x.iso", "x")),
        ("a ROM file that climbs out from under a folder", rom_named(false, "psx", "a/../../x.iso", "x")),
        ("an absolute ROM file", rom_named(false, "psx", &format!("{elsewhere}/x.iso"), "x")),
        ("no ROM file name at all", rom_named(false, "psx", "", "")),
        ("a ROM file name with depth, which the download could not ask for", rom_named(false, "psx", "USA/Game.iso", "Game")),
    ];
    for (what, rom) in cases {
        let server = willing_server().await;
        let root = tempfile::tempdir().unwrap();
        let err = install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await.unwrap_err();
        assert!(err.to_string().contains("unsafe"), "{what}: {err}");
        assert!(server.received_requests().await.unwrap().is_empty(), "{what}: nothing may be downloaded");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0, "{what}: nothing may be created in the ROM folder");
        assert_eq!(std::fs::read_dir(victim.path()).unwrap().count(), 0, "{what}: nothing may be written where the server pointed");
    }
}

#[tokio::test]
async fn an_installed_rom_remembers_the_folder_it_went_into() {
    let server = willing_server().await;
    let rom = rom_named(false, "psx", "Game.iso", "Game");
    let t = tempfile::tempdir().unwrap();
    let l = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();
    assert_eq!(l.root.as_deref(), Some(t.path()));
    assert!(l.path.starts_with(t.path()));
}

async fn bios_server(body: &[u8]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/firmware/9/content/scph5501.bin")).respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec())).mount(&server).await;
    server
}

fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn a_download_that_fails_its_checksum_leaves_the_existing_bios_alone() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("bios");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scph5501.bin"), b"WORKING BIOS").unwrap();
    let server = bios_server(b"CORRUPT").await;
    let err = install_bios(&client(&server), &psx_platform("490f666e1afb15b7362b406ed1cea246"), &dir, &mut |_, _| {}).await.unwrap_err();
    assert!(err.to_string().contains("checksum mismatch"), "{err}");
    assert!(err.to_string().contains("existing file was left"), "{err}");
    assert_eq!(std::fs::read(dir.join("scph5501.bin")).unwrap(), b"WORKING BIOS");
    assert_eq!(names_in(&dir), ["scph5501.bin"], "no side file or partial download is left behind");
}

#[tokio::test]
async fn a_checked_download_replaces_a_bios_with_a_different_checksum() {
    let data = b"THE RIGHT BIOS".to_vec();
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("bios");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scph5501.bin"), b"OLD DUMP").unwrap();
    let server = bios_server(&data).await;
    let r = install_bios(&client(&server), &psx_platform(&md5_bytes(&data)), &dir, &mut |_, _| {}).await.unwrap();
    assert_eq!(r[0].status, BiosStatus::Installed);
    assert_eq!(std::fs::read(dir.join("scph5501.bin")).unwrap(), data);
    assert_eq!(names_in(&dir), ["scph5501.bin"]);
}

#[tokio::test]
async fn a_bios_with_no_checksum_on_the_server_is_installed_unverified_without_leftovers() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("bios");
    let server = bios_server(b"WHATEVER").await;
    let r = install_bios(&client(&server), &psx_platform(""), &dir, &mut |_, _| {}).await.unwrap();
    assert_eq!(r[0].status, BiosStatus::InstalledUnverified);
    assert_eq!(std::fs::read(dir.join("scph5501.bin")).unwrap(), b"WHATEVER");
    assert_eq!(names_in(&dir), ["scph5501.bin"]);
}

#[tokio::test]
async fn a_bios_download_that_fails_midway_leaves_the_existing_bios_alone_too() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("bios");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scph5501.bin"), b"WORKING BIOS").unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    assert!(install_bios(&client(&server), &psx_platform("490f666e1afb15b7362b406ed1cea246"), &dir, &mut |_, _| {}).await.is_err());
    assert_eq!(std::fs::read(dir.join("scph5501.bin")).unwrap(), b"WORKING BIOS");
    assert_eq!(names_in(&dir), ["scph5501.bin"]);
}

fn pcsx2_in(root: &std::path::Path) -> Config {
    let exe = root.join("pcsx2-qt");
    std::fs::write(&exe, "").unwrap();
    let mut cfg = Config::default();
    cfg.emulator_paths.insert("pcsx2".into(), exe);
    cfg
}

fn resolver<'a>(cfg: &'a Config, root: &std::path::Path) -> Resolver<'a> {
    Resolver { cfg, os: Os::Linux, pctx: PathCtx { home: Some(root.into()), xdg_config: Some(root.join("cfg")), ..Default::default() } }
}

async fn mock_platforms(server: &MockServer, body: serde_json::Value) {
    Mock::given(method("GET")).and(path("/api/platforms")).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(server).await;
}

fn ps2(firmware: serde_json::Value) -> serde_json::Value {
    json!({"id": 8, "slug": "ps2", "fs_slug": "ps2", "name": "PlayStation 2", "firmware": firmware})
}

#[tokio::test]
async fn bios_goes_into_the_folder_the_platforms_emulator_reads() {
    let data = b"PS2BIOS".to_vec();
    let server = MockServer::start().await;
    mock_platforms(&server, json!([ps2(json!([{"id": 4, "platform_id": 8, "file_name": "scph70012.bin", "md5_hash": md5_bytes(&data)}]))])).await;
    Mock::given(method("GET")).and(path("/api/firmware/4/content/scph70012.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(data.clone())).mount(&server).await;
    let t = tempfile::tempdir().unwrap();
    let cfg = pcsx2_in(t.path());

    let (dir, done) = install_platform_bios(&client(&server), &resolver(&cfg, t.path()), "ps2", &mut |_, _| {}).await.unwrap();

    assert!(dir.ends_with("PCSX2/bios"), "{dir:?}");
    assert_eq!(std::fs::read(dir.join("scph70012.bin")).unwrap(), data);
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].status, BiosStatus::Installed);
}

#[tokio::test]
async fn bios_for_a_platform_the_server_does_not_have_is_refused_plainly() {
    let server = MockServer::start().await;
    mock_platforms(&server, json!([ps2(json!([]))])).await;
    let t = tempfile::tempdir().unwrap();
    let cfg = pcsx2_in(t.path());

    let err = install_platform_bios(&client(&server), &resolver(&cfg, t.path()), "dreamcast", &mut |_, _| {}).await.unwrap_err();

    assert_eq!(err.to_string(), "no platform 'dreamcast' on the server");
}

#[tokio::test]
async fn a_platform_with_no_bios_on_the_server_says_where_to_put_it() {
    let server = MockServer::start().await;
    mock_platforms(&server, json!([ps2(json!([]))])).await;
    let t = tempfile::tempdir().unwrap();
    let cfg = pcsx2_in(t.path());

    let err = install_platform_bios(&client(&server), &resolver(&cfg, t.path()), "ps2", &mut |_, _| {}).await.unwrap_err().to_string();

    assert!(err.contains("no BIOS files for PlayStation 2") && err.contains("rescan"), "{err}");
}

#[tokio::test]
async fn no_download_is_attempted_when_the_emulator_is_not_installed() {
    let server = MockServer::start().await;
    mock_platforms(&server, json!([ps2(json!([{"id": 4, "platform_id": 8, "file_name": "scph70012.bin", "md5_hash": "x"}]))])).await;
    let t = tempfile::tempdir().unwrap();
    let cfg = Config::default(); // no PCSX2 path, and nothing of it under `t`

    let err = install_platform_bios(&client(&server), &resolver(&cfg, t.path()), "ps2", &mut |_, _| {}).await.unwrap_err().to_string();

    assert!(err.contains("PCSX2 was not found"), "{err}");
    let downloads = server.received_requests().await.unwrap().iter().filter(|r| r.url.path().starts_with("/api/firmware")).count();
    assert_eq!(downloads, 0);
}

#[test]
fn an_archive_entry_that_climbs_out_of_the_folder_is_refused_and_nothing_is_written_outside() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("evil.zip");
    let mut zw = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    zw.start_file("ok.cue", opts).unwrap();
    zw.write_all(b"fine").unwrap();
    zw.start_file("../escaped.txt", opts).unwrap();
    zw.write_all(b"nope").unwrap();
    zw.finish().unwrap();

    let dest = t.path().join("library/psx/Game");
    let err = extract_zip(&zip_path, &dest).unwrap_err();
    assert!(err.to_string().contains("unsafe path in ROM archive"), "{err}");
    assert!(!dest.parent().unwrap().join("escaped.txt").exists(), "written beside the game folder");
    assert!(!t.path().join("escaped.txt").exists());
}

#[test]
fn a_damaged_archive_entry_is_an_error_not_a_quietly_broken_file() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("bad.zip");
    let mut zw = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    zw.start_file("disc.bin", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
    zw.write_all(&[0x55u8; 4096]).unwrap();
    zw.finish().unwrap();
    let mut bytes = std::fs::read(&zip_path).unwrap();
    let at = bytes.windows(4).position(|w| w == [0x55; 4]).unwrap() + 100;
    bytes[at] ^= 0xFF;
    std::fs::write(&zip_path, bytes).unwrap();

    let err = extract_zip(&zip_path, &t.path().join("out")).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("checksum") || err.to_string().to_lowercase().contains("crc"), "{err}");
}

fn zip_with(entries: &[(&str, &[u8])], damage: bool) -> Vec<u8> {
    let mut zw = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in entries {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(data).unwrap();
    }
    let mut bytes = zw.finish().unwrap().into_inner();
    if damage {
        let at = bytes.windows(4).position(|w| w == [0x55; 4]).expect("an entry of 0x55 bytes") + 100;
        bytes[at] ^= 0xFF;
    }
    bytes
}

const DISC: [u8; 4096] = [0x55; 4096];

fn damaged_game() -> Vec<u8> {
    zip_with(&[("Game.cue", b"FILE \"disc.bin\" BINARY"), ("extras/readme.txt", b"hello"), ("disc.bin", &DISC)], true)
}

#[test]
fn an_archive_that_fails_after_some_entries_were_written_leaves_nothing_of_the_game() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("bad.zip");
    std::fs::write(&zip_path, damaged_game()).unwrap();
    let platform = t.path().join("library/psx");
    let dest = platform.join("Game");

    let err = extract_zip(&zip_path, &dest).unwrap_err().to_string().to_lowercase();

    assert!(err.contains("checksum") || err.contains("crc"), "{err}");
    assert!(!dest.exists(), "a half-unpacked game must not be left under the game's name");
    assert!(names_in(&platform).is_empty(), "nor beside it under a hidden one: {:?}", names_in(&platform));
}

#[test]
fn an_unsafe_entry_after_good_ones_leaves_nothing_either() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("evil.zip");
    std::fs::write(&zip_path, zip_with(&[("Game.cue", b"x"), ("sub/a.bin", b"y"), ("../escaped.txt", b"nope")], false)).unwrap();
    let platform = t.path().join("library/psx");

    let err = extract_zip(&zip_path, &platform.join("Game")).unwrap_err();

    assert!(err.to_string().contains("unsafe path in ROM archive"), "{err}");
    assert!(names_in(&platform).is_empty(), "{:?}", names_in(&platform));
    assert!(!t.path().join("library/escaped.txt").exists() && !t.path().join("escaped.txt").exists());
}

#[test]
fn something_that_is_not_an_archive_touches_nothing() {
    let t = tempfile::tempdir().unwrap();
    let not_a_zip = t.path().join("not.zip");
    std::fs::write(&not_a_zip, b"<html>502 Bad Gateway</html>").unwrap();
    let dest = t.path().join("library/psx/Game");

    assert!(extract_zip(&not_a_zip, &dest).is_err());
    assert!(!t.path().join("library").exists(), "not even the folders above the game are made");
}

#[test]
fn a_game_already_in_the_folder_is_still_there_when_unpacking_a_new_one_fails() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("bad.zip");
    std::fs::write(&zip_path, damaged_game()).unwrap();
    let platform = t.path().join("psx");
    let dest = platform.join("Game");
    std::fs::create_dir_all(dest.join("sub")).unwrap();
    std::fs::write(dest.join("Game.cue"), b"the old one").unwrap();
    std::fs::write(dest.join("sub/saves.dat"), b"kept").unwrap();

    assert!(extract_zip(&zip_path, &dest).is_err());

    assert_eq!(std::fs::read(dest.join("Game.cue")).unwrap(), b"the old one");
    assert_eq!(std::fs::read(dest.join("sub/saves.dat")).unwrap(), b"kept");
    assert_eq!(names_in(&platform), ["Game"], "no leftovers beside it");
}

#[test]
fn a_good_archive_takes_the_place_of_what_was_in_the_folder_instead_of_mixing_with_it() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("game.zip");
    std::fs::write(&zip_path, zip_with(&[("Game.cue", b"new"), ("Disc 2/disc2.bin", b"d2")], false)).unwrap();
    let platform = t.path().join("psx");
    let dest = platform.join("Game");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("leftover-of-a-failed-install.bin"), b"stale").unwrap();
    std::fs::write(dest.join("Game.cue"), b"old").unwrap();

    extract_zip(&zip_path, &dest).unwrap();

    assert_eq!(std::fs::read(dest.join("Game.cue")).unwrap(), b"new");
    assert_eq!(std::fs::read(dest.join("Disc 2/disc2.bin")).unwrap(), b"d2");
    assert!(!dest.join("leftover-of-a-failed-install.bin").exists(), "{:?}", names_in(&dest));
    assert_eq!(names_in(&platform), ["Game"], "no staging or backup folder is left");
}

#[test]
fn what_an_earlier_crash_left_in_the_staging_place_does_not_get_into_the_game() {
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("game.zip");
    std::fs::write(&zip_path, zip_with(&[("Game.cue", b"new")], false)).unwrap();
    let platform = t.path().join("psx");
    let stale = platform.join(".Game.extracting");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("half.bin"), b"from the crash").unwrap();

    extract_zip(&zip_path, &platform.join("Game")).unwrap();

    assert_eq!(names_in(&platform.join("Game")), ["Game.cue"]);
    assert_eq!(names_in(&platform), ["Game"]);
}

#[tokio::test]
async fn a_multi_file_rom_whose_archive_is_damaged_installs_nothing() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/roms/21/content/Game")).respond_with(ResponseTemplate::new(200).set_body_bytes(damaged_game())).mount(&server).await;
    let root = tempfile::tempdir().unwrap();
    let rom = rom_named(true, "psx", "Game", "Game");

    let err = install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await.unwrap_err().to_string().to_lowercase();

    assert!(err.contains("checksum") || err.contains("crc"), "{err}");
    assert!(names_in(&root.path().join("psx")).is_empty(), "{:?}", names_in(&root.path().join("psx")));
}

#[tokio::test]
async fn a_bios_name_that_leaves_the_bios_folder_is_refused_before_anything_is_fetched() {
    let server = willing_server().await;
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("bios");
    for name in ["../escaped.bin", "a/../../escaped.bin", "/tmp/escaped.bin", "sub/scph.bin", "", ".."] {
        let platform: Platform = serde_json::from_value(json!({
            "id": 5, "slug": "psx", "fs_slug": "psx", "name": "PlayStation",
            "firmware": [{"id": 9, "platform_id": 5, "file_name": name, "md5_hash": ""}]
        }))
        .unwrap();
        let err = install_bios(&client(&server), &platform, &dir, &mut |_, _| {}).await.unwrap_err().to_string();
        assert!(err.contains("unsafe firmware name"), "{name:?}: {err}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(!t.path().join("escaped.bin").exists() && !dir.exists());
}

fn on_disk(name: &str, windows_name: &str) -> String {
    if cfg!(windows) { windows_name } else { name }.to_string()
}

#[tokio::test]
async fn a_single_file_rom_with_a_colon_is_asked_for_by_its_name_and_saved_under_one_the_disk_takes() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path_regex(r"^/api/roms/21/content/Zelda:%20Ocarina%20of%20Time\.z64$")).respond_with(ResponseTemplate::new(200).set_body_bytes(b"ROMDATA".to_vec())).mount(&server).await;
    let root = tempfile::tempdir().unwrap();
    let rom = rom_named(false, "n64", "Zelda: Ocarina of Time.z64", "Zelda: Ocarina of Time");

    let installed = install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await.unwrap();

    let want = on_disk("Zelda: Ocarina of Time.z64", "Zelda - Ocarina of Time.z64");
    assert_eq!(names_in(&root.path().join("n64")), [want.clone()]);
    assert_eq!(installed.launch_path, root.path().join("n64").join(&want));
    assert_eq!(installed.path, installed.launch_path);
    assert_eq!(installed.stem, want.trim_end_matches(".z64"), "an emulator names its saves after this");
    assert_eq!(std::fs::read(&installed.launch_path).unwrap(), b"ROMDATA");
}

#[tokio::test]
async fn a_second_install_of_a_rom_with_a_colon_finds_the_file_the_first_one_made() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path_regex(r"^/api/roms/21/content/Zelda:%20Ocarina%20of%20Time\.z64$")).respond_with(ResponseTemplate::new(200).set_body_bytes(b"ROMDATA".to_vec())).mount(&server).await;
    let root = tempfile::tempdir().unwrap();
    let mut rom = rom_named(false, "n64", "Zelda: Ocarina of Time.z64", "Zelda: Ocarina of Time");
    rom.fs_size_bytes = 7;

    install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await.unwrap();
    install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await.unwrap();

    assert_eq!(server.received_requests().await.unwrap().len(), 1, "the file is already there, under the name on disk");
}

#[tokio::test]
async fn a_multi_file_rom_with_a_colon_is_unpacked_into_a_folder_the_disk_takes() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path_regex(r"^/api/roms/21/content/Final%20Fantasy%20VII:%20Disc%201$")).respond_with(ResponseTemplate::new(200).set_body_bytes(zip_with(&[("FF7.cue", b"FILE \"FF7.bin\" BINARY"), ("FF7.bin", b"data")], false))).mount(&server).await;
    let root = tempfile::tempdir().unwrap();
    let rom = rom_named(true, "psx", "Final Fantasy VII: Disc 1", "Final Fantasy VII: Disc 1");

    let installed = install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await.unwrap();

    let folder = on_disk("Final Fantasy VII: Disc 1", "Final Fantasy VII - Disc 1");
    assert_eq!(names_in(&root.path().join("psx")), [folder.clone()], "and no download or staging file beside it");
    assert_eq!(installed.path, root.path().join("psx").join(&folder));
    assert_eq!(installed.launch_path, installed.path.join("FF7.cue"), "what is inside the archive keeps its names");
}

#[tokio::test]
async fn a_bios_with_a_name_windows_would_mangle_is_installed_under_one_the_disk_takes() {
    let data = b"BIOSBYTES".to_vec();
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path_regex(r"^/api/firmware/9/content/scph:%205501\.bin$")).respond_with(ResponseTemplate::new(200).set_body_bytes(data.clone())).mount(&server).await;
    let platform: Platform = serde_json::from_value(json!({
        "id": 5, "slug": "psx", "fs_slug": "psx", "name": "PlayStation",
        "firmware": [{"id": 9, "platform_id": 5, "file_name": "scph: 5501.bin", "md5_hash": md5_bytes(&data)}]
    }))
    .unwrap();
    let t = tempfile::tempdir().unwrap();

    let out = install_bios(&client(&server), &platform, t.path(), &mut |_, _| {}).await.unwrap();

    assert_eq!(out[0].status, BiosStatus::Installed);
    assert_eq!(names_in(t.path()), [on_disk("scph: 5501.bin", "scph - 5501.bin")]);
}

#[tokio::test]
async fn a_rom_name_that_is_not_one_files_name_is_still_refused_however_it_could_be_changed() {
    let server = willing_server().await;
    let root = tempfile::tempdir().unwrap();
    for rom in [rom_named(false, "n64", "a/../../x: y.z64", "x"), rom_named(false, "n64", "???", "x"), rom_named(true, "n64", "x", "../y: z")] {
        let ok_on_linux = !cfg!(windows) && rom.fs_name == "???";
        let r = install_rom(&client(&server), &rom, root.path(), &mut |_, _| {}).await;
        assert!(ok_on_linux || r.is_err(), "{:?}", rom.fs_name);
    }
    assert!(!root.path().parent().unwrap().join("y: z").exists());
}

/// A ROM kept in a folder, with `files` as RomM lists them, each given by its path inside the folder.
fn folder_rom(nested_single: bool, files: &[&str]) -> Rom {
    let files: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, f)| json!({"id": i + 1, "rom_id": 30, "file_name": f.rsplit('/').next(), "file_size_bytes": 4}))
        .collect();
    serde_json::from_value(json!({
        "id": 30, "name": "Zelda", "fs_name": "Zelda", "fs_name_no_ext": "Zelda", "fs_size_bytes": 4,
        "platform_id": 3, "platform_slug": "n64", "platform_fs_slug": "n64",
        "has_multiple_files": false, "has_nested_single_file": nested_single, "files": files
    }))
    .unwrap()
}

async fn folder_server(body: Vec<u8>) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/roms/30/content/Zelda")).respond_with(ResponseTemplate::new(200).set_body_bytes(body)).mount(&server).await;
    server
}

#[tokio::test]
async fn a_folder_with_one_top_level_file_is_unpacked_and_launches_that_file() {
    let files = ["zelda.z64", "hack/redux.z64", "update/v1.z64", "dlc/extra.z64"];
    // RomM 5.4 adds a playlist naming every file to a zip that has none
    let playlist: &[u8] = b"dlc/extra.z64\nhack/redux.z64\nupdate/v1.z64\nzelda.z64\n";
    let mut entries: Vec<(&str, &[u8])> = files.iter().map(|f| (*f, b"data".as_slice())).collect();
    entries.push(("Zelda.m3u", playlist));
    let server = folder_server(zip_with(&entries, false)).await;
    let t = tempfile::tempdir().unwrap();

    let l = install_rom(&client(&server), &folder_rom(true, &files), t.path(), &mut |_, _| {}).await.unwrap();

    assert_eq!(l.path, t.path().join("n64/Zelda"));
    assert_eq!(l.launch_path, l.path.join("zelda.z64"));
    assert_eq!(l.stem, "zelda");
    assert!(l.path.join("update/v1.z64").is_file());
}

#[tokio::test]
async fn a_folder_with_no_top_level_file_is_still_unpacked() {
    let files = ["base/zelda.z64", "update/v1.z64"];
    let entries: Vec<(&str, &[u8])> = files.iter().map(|f| (*f, b"data".as_slice())).collect();
    let server = folder_server(zip_with(&entries, false)).await;
    let t = tempfile::tempdir().unwrap();

    let l = install_rom(&client(&server), &folder_rom(false, &files), t.path(), &mut |_, _| {}).await.unwrap();

    assert_eq!(l.launch_path, t.path().join("n64/Zelda/base/zelda.z64"));
}

#[tokio::test]
async fn the_only_file_of_a_folder_keeps_its_own_name_and_is_not_fetched_twice() {
    let server = folder_server(b"DATA".to_vec()).await;
    let t = tempfile::tempdir().unwrap();
    let rom = folder_rom(true, &["Zelda (USA).z64"]);

    install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();
    let l = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();

    assert_eq!(l.path, t.path().join("n64/Zelda"));
    assert_eq!(l.launch_path, l.path.join("Zelda (USA).z64"));
    assert_eq!(l.stem, "Zelda (USA)");
    assert_eq!(std::fs::read(&l.launch_path).unwrap(), b"DATA");
    assert_eq!(names_in(&t.path().join("n64")), ["Zelda"], "no temporary file is left");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_file_an_earlier_version_left_under_the_folders_name_is_replaced() {
    let zipped = zip_with(&[("zelda.z64", b"data"), ("update/v1.z64", b"data")], false);
    for (body, rom) in [(b"DATA".to_vec(), folder_rom(true, &["zelda.z64"])), (zipped, folder_rom(true, &["zelda.z64", "update/v1.z64"]))] {
        let server = folder_server(body).await;
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("n64")).unwrap();
        std::fs::write(t.path().join("n64/Zelda"), b"what the old version wrote").unwrap();

        let l = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();

        assert_eq!(l.launch_path, t.path().join("n64/Zelda/zelda.z64"));
        assert!(l.launch_path.is_file());
    }
}

fn listed_rom(extra: serde_json::Value) -> Rom {
    let mut v = json!({
        "id": 11, "name": "Okami", "fs_name": "Okami.iso", "fs_name_no_ext": "Okami", "fs_size_bytes": 7,
        "platform_id": 4, "platform_slug": "ps2", "platform_fs_slug": "ps2"
    });
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(v).unwrap()
}

#[test]
fn a_game_with_nothing_behind_it_on_the_server_says_why() {
    let why = |extra| listed_rom(extra).no_file_reason();
    assert_eq!(why(json!({})), None);
    assert_eq!(why(json!({"has_file_on_disk": true})), None);
    assert!(why(json!({"has_file_on_disk": false, "is_physical": true})).unwrap().contains("physical"));
    assert!(why(json!({"has_file_on_disk": false, "missing_from_fs": true})).unwrap().contains("missing"));
    assert!(why(json!({"has_file_on_disk": false, "is_metadata_only": true})).is_some());
    // An older server has only the flags.
    assert!(why(json!({"missing_from_fs": true})).is_some());
    assert!(why(json!({"is_physical": true})).is_some());
}

#[tokio::test]
async fn a_game_without_a_file_is_refused_before_asking_for_it() {
    let server = MockServer::start().await;
    let t = tempfile::tempdir().unwrap();
    let rom = listed_rom(json!({"has_file_on_disk": false, "is_physical": true, "fs_size_bytes": 0}));
    let err = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap_err().to_string();
    assert!(err.contains("physical"), "{err}");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 0, "nothing is left behind");
}

#[tokio::test]
async fn an_intact_copy_already_on_disk_is_still_picked_up_when_the_server_lost_its_file() {
    let server = MockServer::start().await;
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("ps2")).unwrap();
    std::fs::write(t.path().join("ps2/Okami.iso"), b"ROMDATA").unwrap();
    let rom = listed_rom(json!({"has_file_on_disk": false, "missing_from_fs": true}));
    let local = install_rom(&client(&server), &rom, t.path(), &mut |_, _| {}).await.unwrap();
    assert_eq!(local.launch_path, t.path().join("ps2/Okami.iso"));
}
