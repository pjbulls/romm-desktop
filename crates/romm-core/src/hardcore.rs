use std::path::PathBuf;

use crate::profiles::{Flag, HardcoreRule, SettingsFormat};
use crate::retroarch;
use crate::route;
use crate::sync::EmuEnv;

const MAGIC: [u8; 8] = *b"ARGOSY\x01\x00";
const JSON: &[u8] = br#"{"h":true,"v":1}"#;
const MAX_JSON: usize = 1024;
const TAIL: usize = 4 + MAGIC.len();
pub const MARKER_LEN: usize = JSON.len() + TAIL;

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn split(data: &[u8]) -> (&[u8], bool) {
    if data.len() < TAIL || data[data.len() - MAGIC.len()..] != MAGIC {
        return (data, false);
    }
    let len_at = data.len() - TAIL;
    let json_len = u32::from_le_bytes([data[len_at], data[len_at + 1], data[len_at + 2], data[len_at + 3]]) as usize;
    if json_len > MAX_JSON || json_len > len_at {
        return (data, false);
    }
    let json = &data[len_at - json_len..len_at];
    if !contains(json, br#""h":true"#) {
        return (data, false);
    }
    (&data[..len_at - json_len], true)
}

pub fn is_marked(data: &[u8]) -> bool {
    split(data).1
}

pub fn mark(data: &[u8]) -> Vec<u8> {
    if is_marked(data) {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len() + JSON.len() + TAIL);
    out.extend_from_slice(data);
    out.extend_from_slice(JSON);
    out.extend_from_slice(&(JSON.len() as u32).to_le_bytes());
    out.extend_from_slice(&MAGIC);
    out
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn settings_files(env: &EmuEnv, rule: &HardcoreRule) -> Vec<PathBuf> {
    if env.profile.id == "dolphin" {
        return route::dolphin_config_candidates(&env.data_root, &rule.file, env.xdg_config.as_deref());
    }
    vec![env.data_root.join(&rule.file)]
}

pub fn evaluate(rule: &HardcoreRule, text: &str) -> bool {
    let values = match rule.format {
        SettingsFormat::Ini => route::ini_section(text, &rule.section),
        SettingsFormat::Cfg => retroarch::parse_cfg(text),
    };
    let on = |f: &Flag| values.get(&f.key).and_then(|v| parse_bool(v)).unwrap_or(f.default);
    on(&rule.enabled) && on(&rule.mode)
}

pub fn session_is_hardcore(env: &EmuEnv) -> bool {
    let Some(rule) = env.profile.hardcore.as_ref() else { return false };
    let Some(text) = settings_files(env, rule).iter().find_map(|p| std::fs::read_to_string(p).ok()) else { return false };
    evaluate(rule, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles;

    fn rule(id: &str) -> HardcoreRule {
        profiles::get(id).unwrap().hardcore.unwrap_or_else(|| panic!("{id} has no hardcore rule"))
    }

    fn argosys_trailer() -> Vec<u8> {
        let json = br#"{"h":true,"v":1}"#;
        let mut t = json.to_vec();
        t.extend_from_slice(&(json.len() as u32).to_le_bytes());
        t.extend_from_slice(b"ARGOSY\x01\x00");
        t
    }

    #[test]
    fn mark_writes_exactly_what_argosy_writes() {
        let mut expected = b"SAVE".to_vec();
        expected.extend(argosys_trailer());
        assert_eq!(mark(b"SAVE"), expected);
        assert_eq!(mark(b"SAVE").len(), 4 + 16 + 12);
    }

    #[test]
    fn split_reads_a_marker_back_and_returns_the_save_whole() {
        let marked = mark(b"SAVE DATA");
        assert_eq!(split(&marked), (&b"SAVE DATA"[..], true));
        assert!(is_marked(&marked));
        assert_eq!(split(b"SAVE DATA"), (&b"SAVE DATA"[..], false));
        assert_eq!(split(b""), (&b""[..], false));
    }

    #[test]
    fn a_save_that_is_only_a_marker_is_an_empty_marked_save() {
        assert_eq!(split(&argosys_trailer()), (&b""[..], true));
    }

    #[test]
    fn a_marked_save_is_not_marked_twice() {
        let once = mark(b"SAVE");
        assert_eq!(mark(&once), once);
    }

    #[test]
    fn what_argosy_would_not_call_a_marker_is_not_one() {
        let mut wrong_magic = mark(b"SAVE");
        *wrong_magic.last_mut().unwrap() = 1;
        let casual = {
            let json = br#"{"h":false,"v":1}"#;
            let mut v = b"SAVE".to_vec();
            v.extend_from_slice(json);
            v.extend_from_slice(&(json.len() as u32).to_le_bytes());
            v.extend_from_slice(b"ARGOSY\x01\x00");
            v
        };
        let too_long = {
            let mut v = b"SAVE".to_vec();
            v.extend_from_slice(&1025u32.to_le_bytes());
            v.extend_from_slice(b"ARGOSY\x01\x00");
            v
        };
        let longer_than_the_file = {
            let mut v = Vec::new();
            v.extend_from_slice(&100u32.to_le_bytes());
            v.extend_from_slice(b"ARGOSY\x01\x00");
            v
        };
        for (name, data) in [("magic", wrong_magic), ("casual", casual), ("1025", too_long), ("beyond the file", longer_than_the_file), ("tiny", b"ARGOSY\x01\x00".to_vec())] {
            assert!(!is_marked(&data), "{name}");
            assert_eq!(split(&data).0, &data[..], "{name}: handed back whole");
        }
    }

    #[test]
    fn the_marker_of_another_json_version_still_counts_when_it_says_hardcore() {
        let json = br#"{"v":2,"h":true,"x":1}"#;
        let mut v = b"SAVE".to_vec();
        v.extend_from_slice(json);
        v.extend_from_slice(&(json.len() as u32).to_le_bytes());
        v.extend_from_slice(b"ARGOSY\x01\x00");
        assert_eq!(split(&v), (&b"SAVE"[..], true));
    }

    #[test]
    fn emulators_with_retroachievements_have_a_rule_and_the_rest_never_mark() {
        for id in ["ppsspp", "duckstation", "pcsx2", "dolphin", "retroarch"] {
            assert!(profiles::get(id).unwrap().hardcore.is_some(), "{id}");
        }
        for id in ["azahar", "xemu", "xenia", "rpcs3"] {
            assert!(profiles::get(id).unwrap().hardcore.is_none(), "{id}");
        }
    }

    #[test]
    fn ppsspp_is_hardcore_when_achievements_are_on_and_challenge_mode_is_not_turned_off() {
        let r = rule("ppsspp");
        assert!(evaluate(&r, "[Achievements]\nAchievementsEnable = True\nAchievementsChallengeMode = True\n"));
        assert!(evaluate(&r, "[Achievements]\nAchievementsEnable = True\n"));
        assert!(!evaluate(&r, "[Achievements]\nAchievementsEnable = True\nAchievementsChallengeMode = False\n"));
        assert!(!evaluate(&r, "[Achievements]\nAchievementsEnable = False\nAchievementsChallengeMode = True\n"));
        assert!(!evaluate(&r, "[Achievements]\nAchievementsChallengeMode = True\n"));
        assert!(!evaluate(&r, "[Graphics]\nInternalResolution = 2\n"));
        assert!(!evaluate(&r, "[General]\nAchievementsEnable = True\n[Achievements]\n"));
    }

    #[test]
    fn duckstation_and_pcsx2_need_both_switches_and_default_to_off() {
        let ds = rule("duckstation");
        assert!(evaluate(&ds, "[Cheevos]\nEnabled = true\nChallengeMode = true\n"));
        assert!(!evaluate(&ds, "[Cheevos]\nEnabled = true\n"), "DuckStation's challenge mode defaults to off");
        assert!(!evaluate(&ds, "[Cheevos]\nChallengeMode = true\n"));

        let px = rule("pcsx2");
        assert!(evaluate(&px, "[Achievements]\nEnabled = true\nChallengeMode = true\n"));
        assert!(!evaluate(&px, "[Achievements]\nEnabled = true\n"), "PCSX2's challenge mode defaults to off");
        assert!(!evaluate(&px, "[Achievements]\nEnabled = false\nChallengeMode = true\n"));
    }

    #[test]
    fn dolphin_hardcore_defaults_to_on_once_achievements_are_enabled() {
        let r = rule("dolphin");
        assert!(evaluate(&r, "[Achievements]\nEnabled = True\n"));
        assert!(evaluate(&r, "[Achievements]\nEnabled = True\nHardcoreEnabled = True\n"));
        assert!(!evaluate(&r, "[Achievements]\nEnabled = True\nHardcoreEnabled = False\n"));
        assert!(!evaluate(&r, "[Achievements]\nHardcoreEnabled = True\n"));
    }

    #[test]
    fn retroarch_reads_its_quoted_flat_config() {
        let r = rule("retroarch");
        assert!(evaluate(&r, "cheevos_enable = \"true\"\ncheevos_hardcore_mode_enable = \"true\"\n"));
        assert!(evaluate(&r, "cheevos_enable = \"true\"\n"), "hardcore mode defaults to on");
        assert!(!evaluate(&r, "cheevos_enable = \"true\"\ncheevos_hardcore_mode_enable = \"false\"\n"));
        assert!(!evaluate(&r, "cheevos_hardcore_mode_enable = \"true\"\n"), "achievements default to off");
        assert!(!evaluate(&r, "video_fullscreen = \"true\"\n"));
    }

    #[test]
    fn an_unreadable_value_falls_back_to_the_emulators_default() {
        let r = rule("ppsspp");
        assert!(evaluate(&r, "[Achievements]\nAchievementsEnable = True\nAchievementsChallengeMode = maybe\n"));
    }

    fn env(id: &str, root: &std::path::Path) -> EmuEnv {
        EmuEnv { profile: profiles::get(id).unwrap(), data_root: root.to_path_buf(), retroarch: None, core: None, xdg_config: None }
    }

    #[test]
    fn the_session_is_read_from_the_settings_file_in_the_data_root() {
        let t = tempfile::tempdir().unwrap();
        let e = env("ppsspp", t.path());
        assert!(!session_is_hardcore(&e), "no settings file: nothing says hardcore");

        std::fs::create_dir_all(t.path().join("SYSTEM")).unwrap();
        std::fs::write(t.path().join("SYSTEM/ppsspp.ini"), "[Achievements]\nAchievementsEnable = True\n").unwrap();
        assert!(session_is_hardcore(&e));
        std::fs::write(t.path().join("SYSTEM/ppsspp.ini"), "[Achievements]\nAchievementsEnable = True\nAchievementsChallengeMode = False\n").unwrap();
        assert!(!session_is_hardcore(&e));
    }

    #[test]
    fn dolphin_is_read_from_its_config_folder() {
        let t = tempfile::tempdir().unwrap();
        let e = env("dolphin", t.path());
        std::fs::create_dir_all(t.path().join("Config")).unwrap();
        std::fs::write(t.path().join("Config/RetroAchievements.ini"), "[Achievements]\nEnabled = True\nHardcoreEnabled = True\n").unwrap();
        assert!(session_is_hardcore(&e));
    }

    #[test]
    fn dolphin_hardcore_is_read_from_the_xdg_config_folder_when_the_data_folder_has_none() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("share/dolphin-emu");
        std::fs::create_dir_all(&data).unwrap();
        let xdg = t.path().join("config");
        std::fs::create_dir_all(xdg.join("dolphin-emu")).unwrap();
        let write = |dir: &std::path::Path, text: &str| std::fs::write(dir.join("RetroAchievements.ini"), text).unwrap();
        write(&xdg.join("dolphin-emu"), "[Achievements]\nEnabled = True\nHardcoreEnabled = True\n");

        let mut e = env("dolphin", &data);
        assert!(!session_is_hardcore(&e), "no XDG folder is given, so none is looked in");
        e.xdg_config = Some(xdg.clone());
        assert!(session_is_hardcore(&e));

        std::fs::create_dir_all(data.join("Config")).unwrap();
        write(&data.join("Config"), "[Achievements]\nEnabled = True\nHardcoreEnabled = False\n");
        assert!(!session_is_hardcore(&e));
    }

    #[test]
    fn an_emulator_with_no_settings_in_the_places_it_was_given_is_not_hardcore_whatever_the_machine_has() {
        let t = tempfile::tempdir().unwrap();
        for id in ["ppsspp", "duckstation", "pcsx2", "dolphin", "retroarch"] {
            assert!(!session_is_hardcore(&env(id, &t.path().join(id))), "{id}");
        }
    }

    #[test]
    fn an_emulator_without_a_rule_is_never_hardcore() {
        let t = tempfile::tempdir().unwrap();
        for id in ["azahar", "xemu", "xenia", "rpcs3"] {
            assert!(!session_is_hardcore(&env(id, t.path())), "{id}");
        }
    }
}
