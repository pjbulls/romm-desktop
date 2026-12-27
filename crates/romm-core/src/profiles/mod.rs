use serde::Deserialize;

use crate::error::Result;

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Candidate {
    Plain(String),
    Full {
        path: String,
        requires: Option<String>,
        fallback: Option<bool>,
    },
}

impl Candidate {
    pub fn path(&self) -> &str {
        match self {
            Candidate::Plain(p) => p,
            Candidate::Full { path, .. } => path,
        }
    }
    pub fn is_fallback(&self) -> bool {
        matches!(self, Candidate::Full { fallback: Some(true), .. })
    }
    pub fn requires(&self) -> Option<&str> {
        match self {
            Candidate::Plain(_) => None,
            Candidate::Full { requires, .. } => requires.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Detect {
    #[serde(default)]
    pub linux_bins: Vec<String>,
    #[serde(default)]
    pub windows_exes: Vec<String>,
    #[serde(default)]
    pub flatpak_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Launch {
    pub args: Vec<String>,
    #[serde(default)]
    pub no_playlists: bool,
    #[serde(default)]
    pub no_cue_sheets: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DataDirs {
    #[serde(default)]
    pub linux: Vec<Candidate>,
    #[serde(default)]
    pub flatpak: Vec<Candidate>,
    #[serde(default)]
    pub windows: Vec<Candidate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SaveMode {
    Stem,
    Diff,
    Hdd,
    Folder,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveRule {
    pub mode: SaveMode,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StateRule {
    pub mode: SaveMode,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub ignore_extensions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BiosRule {
    pub dir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Root {
    #[default]
    Data,
    Config,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TomlKind {
    #[default]
    String,
    Int,
    Bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Apply {
    Args { args: Vec<String> },
    Ini {
        #[serde(default)]
        root: Root,
        file: String,
        section: String,
        sets: Vec<KeyValue>,
    },
    Toml {
        #[serde(default)]
        root: Root,
        file: String,
        path: String,
        value: String,
        #[serde(default)]
        kind: TomlKind,
    },
    RetroarchOption { sets: Vec<KeyValue> },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SettingChoice {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub apply: Vec<Apply>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Setting {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub core: Option<String>,
    pub choices: Vec<SettingChoice>,
    #[serde(default)]
    pub apply: Vec<Apply>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsFormat {
    #[default]
    Ini,
    Cfg,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Flag {
    pub key: String,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HardcoreRule {
    #[serde(default)]
    pub format: SettingsFormat,
    pub file: String,
    #[serde(default)]
    pub section: String,
    pub enabled: Flag,
    pub mode: Flag,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub detect: Detect,
    pub launch: Launch,
    #[serde(default)]
    pub data: DataDirs,
    #[serde(default)]
    pub saves: Option<SaveRule>,
    #[serde(default)]
    pub states: Option<StateRule>,
    #[serde(default)]
    pub bios: Option<BiosRule>,
    #[serde(default)]
    pub config: DataDirs,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub hardcore: Option<HardcoreRule>,
}

impl Profile {
    pub fn from_toml(s: &str) -> Result<Profile> {
        Ok(toml::from_str(s)?)
    }
}

const BUILTIN: &[&str] = &[
    include_str!("retroarch.toml"),
    include_str!("dolphin.toml"),
    include_str!("ppsspp.toml"),
    include_str!("duckstation.toml"),
    include_str!("pcsx2.toml"),
    include_str!("azahar.toml"),
    include_str!("xemu.toml"),
    include_str!("xenia.toml"),
    include_str!("rpcs3.toml"),
    include_str!("eden.toml"),
    include_str!("ryujinx.toml"),
];

pub const RETROARCH: &str = "retroarch";

pub fn builtin() -> Vec<Profile> {
    BUILTIN
        .iter()
        .map(|s| Profile::from_toml(s).expect("built-in profile must parse"))
        .collect()
}

pub fn get(id: &str) -> Option<Profile> {
    builtin().into_iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCH_ONLY: &[&str] = &[];

    const SAVES_ONLY: &[&str] = &["xemu", "xenia", "rpcs3"];

    // Switch emulators have no save states; their "BIOS" folder is where the keys go.
    const NO_STATES: &[&str] = &["eden", "ryujinx"];

    #[test]
    fn the_emulators_marked_as_unable_to_open_playlists() {
        let marked: Vec<String> = builtin().into_iter().filter(|p| p.launch.no_playlists).map(|p| p.id).collect();
        assert_eq!(marked, ["pcsx2", "xenia"]);
    }

    #[test]
    fn the_emulators_marked_as_unable_to_open_cue_sheets() {
        let marked: Vec<String> = builtin().into_iter().filter(|p| p.launch.no_cue_sheets).map(|p| p.id).collect();
        assert_eq!(marked, ["pcsx2"]);
    }

    #[test]
    fn all_builtin_profiles_parse_and_are_complete() {
        let ps = builtin();
        let ids: Vec<_> = ps.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["retroarch", "dolphin", "ppsspp", "duckstation", "pcsx2", "azahar", "xemu", "xenia", "rpcs3", "eden", "ryujinx"]);
        for p in &ps {
            assert!(p.launch.args.iter().any(|a| a == "{rom}"), "{} launch has no {{rom}}", p.id);
            if LAUNCH_ONLY.contains(&p.id.as_str()) {
                assert!(
                    p.saves.is_none() && p.states.is_none() && p.bios.is_none(),
                    "{} is listed as launch-only but declares save/state/bios rules; remove it from LAUNCH_ONLY",
                    p.id
                );
            } else if SAVES_ONLY.contains(&p.id.as_str()) {
                assert!(p.saves.is_some(), "{} has no save rule", p.id);
                assert!(p.states.is_none() && p.bios.is_none(), "{} is listed as saves-only but has state/bios rules", p.id);
            } else if NO_STATES.contains(&p.id.as_str()) {
                assert!(p.saves.is_some() && p.bios.is_some(), "{} lacks a save or keys rule", p.id);
                assert!(p.states.is_none(), "{} has no save states to declare", p.id);
            } else {
                assert!(p.saves.is_some(), "{} has no save rule", p.id);
                assert!(p.states.is_some(), "{} has no state rule", p.id);
            }
            assert!(!p.data.linux.is_empty() && !p.data.windows.is_empty(), "{} lacks OS data dirs", p.id);
        }
        assert!(get("retroarch").unwrap().launch.args.contains(&"{core}".to_string()));
    }

    #[test]
    fn standalone_emulators_use_their_own_layout_and_retroarch_uses_stems() {
        for id in ["dolphin", "ppsspp", "duckstation", "pcsx2", "azahar", "rpcs3", "eden", "ryujinx"] {
            assert_eq!(get(id).unwrap().saves.unwrap().mode, SaveMode::Diff, "{id}");
        }
        let ra = get("retroarch").unwrap().saves.unwrap();
        assert_eq!(ra.mode, SaveMode::Stem);
        assert_eq!(ra.extensions, ["srm", "sav"]);
    }
}
