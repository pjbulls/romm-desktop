//! What syncing one installed game, or a sweep of them, says about how it went: the one place that
//! decides it, for the desktop app and the CLI alike.

use std::path::Path;

use romm_core::api::RommClient;
use romm_core::config::Config;
use romm_core::paths::{Os, PathCtx};
use romm_core::resolve::Resolver;
use romm_core::session::{sync_installed, GameOutcome, SyncCtx, SyncTotals};
use romm_core::state::{LocalRom, State};
use romm_core::states::StateOptions;
use romm_core::sync::ConflictPolicy;
use wiremock::MockServer;

fn game(platform: &str, name: &str, root: &Path) -> LocalRom {
    let path = root.join(format!("{name}.iso"));
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(&path, b"").unwrap();
    LocalRom { rom_id: 1, name: name.into(), platform_slug: platform.into(), path: path.clone(), root: None, launch_path: path, stem: name.into(), cover_path: None, identity: None }
}

fn resolver<'a>(cfg: &'a Config, home: &Path) -> Resolver<'a> {
    Resolver { cfg, os: Os::Linux, pctx: PathCtx { home: Some(home.into()), xdg_data: Some(home.join("share")), xdg_config: Some(home.join("cfg")), ..Default::default() } }
}

fn ctx<'a>(client: &'a RommClient, backups: &'a Path, states: Option<&'a StateOptions>) -> SyncCtx<'a> {
    SyncCtx { client, device_id: "dev-1", backup_dir: backups, policy: ConflictPolicy::KeepBoth, states }
}

#[tokio::test]
async fn a_game_whose_platform_has_no_emulator_is_nothing_to_sync_and_nothing_is_asked_of_the_server() {
    let t = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let client = RommClient::new(&server.uri(), Some("t".into()), false).unwrap();
    let cfg = Config::default();
    let rom = game("no-such-platform", "Mystery", t.path());

    let out = sync_installed(&ctx(&client, t.path(), None), &resolver(&cfg, t.path()), &mut State::default(), &rom).await;

    assert!(matches!(&out, GameOutcome::NothingToSync(why) if why.contains("no-such-platform")), "{out:?}");
    assert!(!out.failed(), "not a failure, and not worth a word in a sweep");
    assert!(server.received_requests().await.unwrap().is_empty());
    let mut totals = SyncTotals::default();
    totals.add("Mystery", out);
    assert!(totals.skipped.is_empty() && totals.saves.is_empty() && totals.states.is_empty());
}

#[tokio::test]
async fn a_game_whose_emulator_is_set_but_missing_is_skipped_with_the_reason_and_counts_as_a_failure() {
    let t = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let client = RommClient::new(&server.uri(), Some("t".into()), false).unwrap();
    let cfg = Config::default(); // Xenia has no fixed install place on Linux, so it is not found
    let rom = game("xbox360", "Halo 3", t.path());

    let out = sync_installed(&ctx(&client, t.path(), None), &resolver(&cfg, t.path()), &mut State::default(), &rom).await;

    assert!(matches!(&out, GameOutcome::Skipped(why) if why.contains("was not found")), "{out:?}");
    assert!(out.failed());
    assert!(server.received_requests().await.unwrap().is_empty());
    let mut totals = SyncTotals::default();
    totals.add("Halo 3", out);
    assert_eq!(totals.skipped.len(), 1);
    assert!(totals.skipped[0].starts_with("Halo 3: ") && totals.skipped[0].contains("was not found"), "{:?}", totals.skipped);
}

#[tokio::test]
async fn a_round_that_cannot_reach_the_server_fails_the_saves_and_keeps_the_states_failure_as_a_report_entry() {
    let t = tempfile::tempdir().unwrap();
    let exe = t.path().join("PPSSPPSDL");
    std::fs::write(&exe, "").unwrap();
    let mut cfg = Config::default();
    cfg.emulator_paths.insert("ppsspp".into(), exe);
    let rom = game("psp", "Crisis Core [ULUS10064]", &t.path().join("roms"));
    let dead = RommClient::new("http://127.0.0.1:9", Some("t".into()), false).unwrap();
    let opts = StateOptions::default();

    let out = sync_installed(&ctx(&dead, t.path(), Some(&opts)), &resolver(&cfg, t.path()), &mut State::default(), &rom).await;

    let GameOutcome::Synced { saves, states } = &out else { panic!("{out:?}") };
    assert!(saves.is_err(), "the saves could not be exchanged");
    assert_eq!(states.failed.len(), 1, "{:?}", states.failed);
    assert!(states.failed[0].starts_with("states: "), "the states failing is kept as an entry, not raised: {:?}", states.failed);
    assert!(out.failed());

    // In a sweep, a game whose saves failed as a whole is listed by name with the reason.
    let mut totals = SyncTotals::default();
    totals.add("Crisis Core", out);
    assert_eq!(totals.skipped.len(), 1);
    assert!(totals.skipped[0].starts_with("Crisis Core: "), "{:?}", totals.skipped);
}

#[tokio::test]
async fn states_that_are_not_synced_are_not_reported_as_failing() {
    let t = tempfile::tempdir().unwrap();
    let exe = t.path().join("PPSSPPSDL");
    std::fs::write(&exe, "").unwrap();
    let mut cfg = Config::default();
    cfg.emulator_paths.insert("ppsspp".into(), exe);
    let rom = game("psp", "Crisis Core [ULUS10064]", &t.path().join("roms"));
    let dead = RommClient::new("http://127.0.0.1:9", Some("t".into()), false).unwrap();

    let out = sync_installed(&ctx(&dead, t.path(), None), &resolver(&cfg, t.path()), &mut State::default(), &rom).await;

    let GameOutcome::Synced { states, .. } = &out else { panic!("{out:?}") };
    assert!(states.is_empty(), "states were switched off: nothing to say about them");
}
