#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use romm_core::config::Config;
use romm_core::paths::{Os, PathCtx};
use romm_core::resolve::Resolver;
use romm_core::state::LocalRom;

fn retroarch_with_cores(home: &Path, cores: &[&str]) -> (Config, PathBuf, PathBuf) {
    let root = home.join("cfg/retroarch");
    std::fs::create_dir_all(root.join("cores")).unwrap();
    std::fs::create_dir_all(root.join("info")).unwrap();
    std::fs::write(root.join("retroarch.cfg"), "").unwrap();
    for core in cores {
        std::fs::write(root.join(format!("cores/{core}_libretro.so")), "").unwrap();
    }
    let args = home.join("args.txt");
    let exe = home.join("retroarch");
    std::fs::write(&exe, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\n", args.display())).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::default();
    cfg.emulator_paths.insert("retroarch".into(), exe);
    (cfg, root, args)
}

fn game(file: &str) -> LocalRom {
    LocalRom {
        rom_id: 1, name: "Metal Slug".into(), platform_slug: "neogeoaes".into(), path: "/r".into(),
        launch_path: PathBuf::from(format!("/r/{file}")), stem: "mslug".into(), ..Default::default()
    }
}

fn resolver<'a>(cfg: &'a Config, home: &Path) -> Resolver<'a> {
    Resolver { cfg, os: Os::Linux, pctx: PathCtx { home: Some(home.into()), xdg_config: Some(home.join("cfg")), ..Default::default() } }
}

async fn run(cfg: &Config, home: &Path, rom: &LocalRom, args: &Path) -> Vec<String> {
    let mut p = resolver(cfg, home).prepare(rom).unwrap_or_else(|e| panic!("prepare: {e}"));
    assert!(p.command.status().await.unwrap().success());
    std::fs::read_to_string(args).unwrap().lines().map(String::from).collect()
}

#[tokio::test]
async fn automatic_plays_a_zipped_romset_with_fbneo() {
    let t = tempfile::tempdir().unwrap();
    let (cfg, root, args) = retroarch_with_cores(t.path(), &["fbneo", "geolith"]);

    let got = run(&cfg, t.path(), &game("mslug.zip"), &args).await;

    assert_eq!(got, ["-L", &format!("{}/cores/fbneo_libretro.so", root.display()), "/r/mslug.zip"]);
}

#[tokio::test]
async fn geolith_plays_a_neo_file_when_it_is_the_chosen_core() {
    let t = tempfile::tempdir().unwrap();
    let (mut cfg, root, args) = retroarch_with_cores(t.path(), &["fbneo", "geolith"]);
    cfg.platform_emulators.insert("neogeoaes".into(), "retroarch".into());
    cfg.retroarch_cores.insert("neogeoaes".into(), "geolith".into());

    let got = run(&cfg, t.path(), &game("mslug.neo"), &args).await;

    assert_eq!(got, ["-L", &format!("{}/cores/geolith_libretro.so", root.display()), "/r/mslug.neo"]);
}

#[tokio::test]
async fn a_core_that_is_not_installed_is_named_so_it_can_be_got() {
    let t = tempfile::tempdir().unwrap();
    let (mut cfg, _root, _args) = retroarch_with_cores(t.path(), &["fbneo"]);
    cfg.platform_emulators.insert("neogeoaes".into(), "retroarch".into());
    cfg.retroarch_cores.insert("neogeoaes".into(), "geolith".into());

    let said = resolver(&cfg, t.path()).prepare(&game("mslug.neo")).err().expect("no core, no command").to_string();

    assert!(said.contains("'geolith'") && said.contains("isn't installed"), "{said}");
}

#[tokio::test]
async fn the_pocket_models_keep_their_own_core() {
    let t = tempfile::tempdir().unwrap();
    let (cfg, root, args) = retroarch_with_cores(t.path(), &["fbneo", "geolith", "mednafen_ngp"]);
    let mut pocket = game("sonic.ngp");
    pocket.platform_slug = "neo-geo-pocket".into();

    let got = run(&cfg, t.path(), &pocket, &args).await;

    assert_eq!(got, ["-L", &format!("{}/cores/mednafen_ngp_libretro.so", root.display()), "/r/sonic.ngp"]);
}
