use std::borrow::Cow;
use std::path::Path;

use tokio::process::Command;

use crate::detect::{InstallKind, Installed};
use crate::error::{Error, Result};
use crate::profiles::Profile;
use crate::unit;

pub fn playable<'a>(profile: &Profile, rom: &'a Path) -> Result<Cow<'a, Path>> {
    let mut path = Cow::Borrowed(rom);
    if profile.launch.no_playlists && unit::is_playlist(&path) {
        let disc = unit::resolve_playlist(&path);
        if disc == *path {
            return Err(Error::msg(format!(
                "{} can't open playlists, and {} doesn't name a first disc that exists next to it. \
                 Re-install the game, or edit the playlist so its first line is the first disc's file name",
                profile.name,
                path.display()
            )));
        }
        path = Cow::Owned(disc);
    }
    if profile.launch.no_cue_sheets && unit::is_cue_sheet(&path) {
        let track = unit::resolve_cue_sheet(&path);
        if track == *path {
            return Err(Error::msg(format!(
                "{} can't open cue sheets, and {} doesn't name a data track file that exists next to it. \
                 Re-install the game, or point the sheet's FILE line at the .bin",
                profile.name,
                path.display()
            )));
        }
        path = Cow::Owned(track);
    }
    Ok(path)
}

pub fn build_command(
    profile: &Profile,
    installed: &Installed,
    rom: &Path,
    core: Option<&Path>,
    extra_args: &[String],
) -> Result<Command> {
    let rom = playable(profile, rom)?;
    let mut args: Vec<String> = extra_args.to_vec();
    for a in &profile.launch.args {
        args.push(match a.as_str() {
            "{rom}" => rom.to_string_lossy().into_owned(),
            "{core}" => core
                .ok_or_else(|| Error::msg(format!("{} needs a libretro core for this platform", profile.name)))?
                .to_string_lossy()
                .into_owned(),
            other => other.to_string(),
        });
    }
    let mut cmd = match &installed.kind {
        InstallKind::Native(exe) => Command::new(exe),
        InstallKind::Flatpak(id) => {
            let mut c = Command::new("flatpak");
            c.arg("run").arg(id);
            c
        }
    };
    cmd.args(args);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles;

    fn args_of(c: &Command) -> Vec<String> {
        c.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn dolphin_native_and_flatpak() {
        let p = profiles::get("dolphin").unwrap();
        let native = Installed { profile_id: "dolphin".into(), kind: InstallKind::Native("/usr/bin/dolphin-emu".into()) };
        let c = build_command(&p, &native, Path::new("/g/Melee.iso"), None, &[]).unwrap();
        assert_eq!(c.as_std().get_program(), "/usr/bin/dolphin-emu");
        assert_eq!(args_of(&c), ["-b", "-e", "/g/Melee.iso"]);

        let fp = Installed { profile_id: "dolphin".into(), kind: InstallKind::Flatpak("org.DolphinEmu.dolphin-emu".into()) };
        let c = build_command(&p, &fp, Path::new("/g/Melee.iso"), None, &[]).unwrap();
        assert_eq!(c.as_std().get_program(), "flatpak");
        assert_eq!(args_of(&c), ["run", "org.DolphinEmu.dolphin-emu", "-b", "-e", "/g/Melee.iso"]);
    }

    #[test]
    fn retroarch_needs_core_and_extra_args_come_first() {
        let p = profiles::get("retroarch").unwrap();
        let i = Installed { profile_id: "retroarch".into(), kind: InstallKind::Native("/usr/bin/retroarch".into()) };
        assert!(build_command(&p, &i, Path::new("/g/z.sfc"), None, &[]).is_err());
        let c = build_command(&p, &i, Path::new("/g/z.sfc"), Some(Path::new("/c/snes9x_libretro.so")), &["-f".into()]).unwrap();
        assert_eq!(args_of(&c), ["-f", "-L", "/c/snes9x_libretro.so", "/g/z.sfc"]);
    }

    #[test]
    fn azahar_game_goes_last_so_extra_flags_still_work() {
        let p = profiles::get("azahar").unwrap();
        let native = Installed { profile_id: "azahar".into(), kind: InstallKind::Native("/usr/bin/azahar".into()) };
        let rom = Path::new("/g/Super Mario 3D Land.cci");
        let c = build_command(&p, &native, rom, None, &[]).unwrap();
        assert_eq!(c.as_std().get_program(), "/usr/bin/azahar");
        assert_eq!(args_of(&c), ["/g/Super Mario 3D Land.cci"]);
        let c = build_command(&p, &native, rom, None, &["-f".into()]).unwrap();
        assert_eq!(args_of(&c), ["-f", "/g/Super Mario 3D Land.cci"]);

        let fp = Installed { profile_id: "azahar".into(), kind: InstallKind::Flatpak("org.azahar_emu.Azahar".into()) };
        let c = build_command(&p, &fp, rom, None, &[]).unwrap();
        assert_eq!(c.as_std().get_program(), "flatpak");
        assert_eq!(args_of(&c), ["run", "org.azahar_emu.Azahar", "/g/Super Mario 3D Land.cci"]);
    }

    #[test]
    fn xemu_loads_the_disc_with_dvd_path() {
        let p = profiles::get("xemu").unwrap();
        let native = Installed { profile_id: "xemu".into(), kind: InstallKind::Native("/usr/bin/xemu".into()) };
        let rom = Path::new("/g/Halo - Combat Evolved.iso");
        let c = build_command(&p, &native, rom, None, &["-full-screen".into()]).unwrap();
        assert_eq!(args_of(&c), ["-full-screen", "-dvd_path", "/g/Halo - Combat Evolved.iso"]);

        let fp = Installed { profile_id: "xemu".into(), kind: InstallKind::Flatpak("app.xemu.xemu".into()) };
        let c = build_command(&p, &fp, rom, None, &[]).unwrap();
        assert_eq!(args_of(&c), ["run", "app.xemu.xemu", "-dvd_path", "/g/Halo - Combat Evolved.iso"]);
    }

    #[test]
    fn duckstation_stops_option_parsing_before_path() {
        let p = profiles::get("duckstation").unwrap();
        let i = Installed { profile_id: "duckstation".into(), kind: InstallKind::Native("/x/duckstation-qt".into()) };
        let c = build_command(&p, &i, Path::new("/g/-weird name.cue"), None, &[]).unwrap();
        assert_eq!(args_of(&c), ["-batch", "--", "/g/-weird name.cue"]);
    }

    #[test]
    fn xenia_takes_the_game_as_the_positional_target_after_double_dash() {
        let p = profiles::get("xenia").unwrap();
        let native = Installed { profile_id: "xenia".into(), kind: InstallKind::Native("/opt/xenia/xenia_canary".into()) };
        let c = build_command(&p, &native, Path::new("/g/Halo 3.iso"), None, &[]).unwrap();
        assert_eq!(c.as_std().get_program(), "/opt/xenia/xenia_canary");
        assert_eq!(args_of(&c), ["--", "/g/Halo 3.iso"]);
        let c = build_command(&p, &native, Path::new("/g/-odd.iso"), None, &["--fullscreen".into()]).unwrap();
        assert_eq!(args_of(&c), ["--fullscreen", "--", "/g/-odd.iso"]);
    }

    #[test]
    fn rpcs3_boots_the_eboot_without_its_window_and_fullscreen_is_an_extra_flag() {
        let p = profiles::get("rpcs3").unwrap();
        let native = Installed { profile_id: "rpcs3".into(), kind: InstallKind::Native("/opt/rpcs3/rpcs3".into()) };
        let eboot = Path::new("/g/Demon's Souls/PS3_GAME/USRDIR/EBOOT.BIN");
        let c = build_command(&p, &native, eboot, None, &[]).unwrap();
        assert_eq!(args_of(&c), ["--no-gui", "/g/Demon's Souls/PS3_GAME/USRDIR/EBOOT.BIN"]);
        let c = build_command(&p, &native, eboot, None, &["--fullscreen".into()]).unwrap();
        assert_eq!(args_of(&c), ["--fullscreen", "--no-gui", "/g/Demon's Souls/PS3_GAME/USRDIR/EBOOT.BIN"]);

        let fp = Installed { profile_id: "rpcs3".into(), kind: InstallKind::Flatpak("net.rpcs3.RPCS3".into()) };
        let c = build_command(&p, &fp, Path::new("/g/Game.iso"), None, &[]).unwrap();
        assert_eq!(args_of(&c), ["run", "net.rpcs3.RPCS3", "--no-gui", "/g/Game.iso"]);
    }

    fn game(files: &[(&str, &str)]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for (f, body) in files {
            std::fs::write(t.path().join(f), body).unwrap();
        }
        t
    }

    fn xenia() -> (Profile, Installed) {
        (profiles::get("xenia").unwrap(), Installed { profile_id: "xenia".into(), kind: InstallKind::Native("/x/xenia_canary".into()) })
    }

    #[test]
    fn xenia_is_given_the_first_disc_not_the_playlist() {
        let t = game(&[("MyGame (Disk 1).iso", "1"), ("MyGame (Disk 2).iso", "2"), ("MyGame.m3u", "MyGame (Disk 1).iso\nMyGame (Disk 2).iso\n")]);
        let (p, i) = xenia();
        let c = build_command(&p, &i, &t.path().join("MyGame.m3u"), None, &["--fullscreen".into()]).unwrap();
        let disc = t.path().join("MyGame (Disk 1).iso");
        assert_eq!(args_of(&c), ["--fullscreen", "--", disc.to_str().unwrap()]);
    }

    #[test]
    fn xenia_is_given_a_plain_disc_exactly_as_before() {
        let (p, i) = xenia();
        let c = build_command(&p, &i, Path::new("/g/Halo 3.iso"), None, &[]).unwrap();
        assert_eq!(args_of(&c), ["--", "/g/Halo 3.iso"]);
    }

    #[test]
    fn a_playlist_with_no_first_disc_to_be_found_is_an_error_that_says_what_to_do() {
        let t = game(&[("MyGame.m3u", "MyGame (Disk 1).iso\n")]); // the disc is not there
        let (p, i) = xenia();
        let e = build_command(&p, &i, &t.path().join("MyGame.m3u"), None, &[]).unwrap_err().to_string();
        assert!(e.contains("can't open playlists") && e.contains("MyGame.m3u") && e.contains("first disc"), "{e}");
    }

    #[test]
    fn emulators_that_read_playlists_still_get_the_playlist() {
        let t = game(&[("Game (Disc 1).chd", "1"), ("Game.m3u", "Game (Disc 1).chd\n")]);
        let m3u = t.path().join("Game.m3u");
        let ds = profiles::get("duckstation").unwrap();
        let ds_i = Installed { profile_id: "duckstation".into(), kind: InstallKind::Native("/x/duckstation".into()) };
        assert_eq!(args_of(&build_command(&ds, &ds_i, &m3u, None, &[]).unwrap()).last().unwrap(), m3u.to_str().unwrap());
        let ra = profiles::get("retroarch").unwrap();
        let ra_i = Installed { profile_id: "retroarch".into(), kind: InstallKind::Native("/x/retroarch".into()) };
        let c = build_command(&ra, &ra_i, &m3u, Some(Path::new("/c/core.so")), &[]).unwrap();
        assert!(args_of(&c).contains(&m3u.to_string_lossy().into_owned()));
    }

    #[test]
    fn pcsx2_is_given_the_first_disc_not_the_playlist() {
        let t = game(&[("Game (Disc 1).chd", "1"), ("Game (Disc 2).chd", "2"), ("Game.m3u", "Game (Disc 1).chd\nGame (Disc 2).chd\n")]);
        let p = profiles::get("pcsx2").unwrap();
        let i = Installed { profile_id: "pcsx2".into(), kind: InstallKind::Native("/x/pcsx2-qt".into()) };
        let c = build_command(&p, &i, &t.path().join("Game.m3u"), None, &["-fullscreen".into()]).unwrap();
        let disc = t.path().join("Game (Disc 1).chd");
        assert_eq!(args_of(&c), ["-fullscreen", "-batch", "--", disc.to_str().unwrap()]);
        let c = build_command(&p, &i, Path::new("/g/Daxter.iso"), None, &[]).unwrap();
        assert_eq!(args_of(&c), ["-batch", "--", "/g/Daxter.iso"]);
    }

    fn pcsx2() -> (Profile, Installed) {
        (profiles::get("pcsx2").unwrap(), Installed { profile_id: "pcsx2".into(), kind: InstallKind::Native("/x/pcsx2-qt".into()) })
    }

    const CUE: &str = "FILE \"Game.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n";

    #[test]
    fn pcsx2_is_given_the_data_track_not_the_cue_sheet() {
        let t = game(&[("Game.bin", "x"), ("Game.cue", CUE)]);
        let (p, i) = pcsx2();
        let c = build_command(&p, &i, &t.path().join("Game.cue"), None, &["-fullscreen".into()]).unwrap();
        assert_eq!(args_of(&c), ["-fullscreen", "-batch", "--", t.path().join("Game.bin").to_str().unwrap()]);
    }

    #[test]
    fn a_playlist_of_cue_sheets_resolves_all_the_way_to_a_track() {
        let cue2 = CUE.replace("Game.bin", "Game 2.bin");
        let t = game(&[("Game.bin", "1"), ("Game.cue", CUE), ("Game 2.bin", "2"), ("Game 2.cue", &cue2), ("Game.m3u", "Game.cue\nGame 2.cue\n")]);
        let (p, i) = pcsx2();
        let c = build_command(&p, &i, &t.path().join("Game.m3u"), None, &[]).unwrap();
        assert_eq!(args_of(&c), ["-batch", "--", t.path().join("Game.bin").to_str().unwrap()]);
    }

    #[test]
    fn a_cue_sheet_that_names_no_data_file_is_an_error_that_says_what_to_do() {
        let t = game(&[("Game.cue", CUE)]); // the .bin is not there
        let (p, i) = pcsx2();
        let e = build_command(&p, &i, &t.path().join("Game.cue"), None, &[]).unwrap_err().to_string();
        assert!(e.contains("can't open cue sheets") && e.contains("Game.cue") && e.contains("FILE"), "{e}");
    }

    #[test]
    fn emulators_that_read_cue_sheets_still_get_the_sheet() {
        let t = game(&[("Game.bin", "x"), ("Game.cue", CUE)]);
        let sheet = t.path().join("Game.cue");
        let ds = profiles::get("duckstation").unwrap();
        let ds_i = Installed { profile_id: "duckstation".into(), kind: InstallKind::Native("/x/duckstation".into()) };
        assert_eq!(args_of(&build_command(&ds, &ds_i, &sheet, None, &[]).unwrap()).last().unwrap(), sheet.to_str().unwrap());
        let ra = profiles::get("retroarch").unwrap();
        let ra_i = Installed { profile_id: "retroarch".into(), kind: InstallKind::Native("/x/retroarch".into()) };
        let c = build_command(&ra, &ra_i, &sheet, Some(Path::new("/c/core.so")), &[]).unwrap();
        assert!(args_of(&c).contains(&sheet.to_string_lossy().into_owned()));
    }
}
