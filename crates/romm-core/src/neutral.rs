//! The member names RomM accepts in a neutral save unit, and what a unit is pushed under.
//!
//! A port of `check_neutral_unit` in RomM's `backend/handler/snapshots/neutral.py` (the rules as of RomM
//! `d8d9fa788`; they came with save channels in `8a1e6280b`). It is a copy of the server's contract and so can
//! fall behind it: `tests/neutral_names_tests.rs` replays 700 cases that `tests/tools/romm_neutral_oracle.py`
//! got from RomM's own code, and the same script regenerates them.
//!
//! RomM looks at a neutral unit's *names* when a push carries it: a zip by its entries, a single file by the file
//! name of the upload, each against the platform's neutral form, with `fullmatch`. That is why `upload_name`
//! exists: Sigil calls a cart's raw save `Game.srm`, which RomM refuses for a Game Boy as it would any file named
//! after the game, and this app used to send every unit under `<rom name>.<extension>`.
//!
//! The check is *not* run before a push. The server is the one that decides, and a client that refuses on its
//! own copy of the rules would go on refusing after RomM relaxed them.

use crate::unit::Shape;
use std::fmt;

/// One platform's neutral form: which member names are allowed, and which of them makes it a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// `save.sram` (NES, SNES, Genesis and friends).
    Battery,
    /// `save.sram`, and `clock.rtc` beside it (Game Boy, Game Boy Color, GBA).
    Clocked,
    /// `save.raw` (NDS, Jaguar, Lynx, Neo Geo Pocket, WonderSwan, Pokemon Mini).
    Raw,
    /// `backup.ram` and `cart.ram` (Sega CD, Saturn).
    BackupRam,
    /// `eeprom`, `pak1`..`pak4`, `sram`, `flash`.
    N64,
    /// `vmu_<A-D><1-2>.bin`.
    Dreamcast,
}

impl Form {
    fn allows(self, name: &str) -> bool {
        match self {
            Form::Battery => name == "save.sram",
            Form::Clocked => matches!(name, "save.sram" | "clock.rtc"),
            Form::Raw => name == "save.raw",
            Form::BackupRam => matches!(name, "backup.ram" | "cart.ram"),
            Form::N64 => matches!(name, "eeprom" | "pak1" | "pak2" | "pak3" | "pak4" | "sram" | "flash"),
            Form::Dreamcast => {
                let b = name.as_bytes();
                b.len() == 10 && name.starts_with("vmu_") && matches!(b[4], b'A'..=b'D') && matches!(b[5], b'1' | b'2') && name.ends_with(".bin")
            }
        }
    }

    /// Whether a member of this name is the save itself (a clock alone is not one). RomM wants at least one.
    fn is_save(self, name: &str) -> bool {
        match self {
            Form::Clocked => name == "save.sram",
            other => other.allows(name),
        }
    }

    /// The one name a single-file unit of this form can have, where there is only one.
    fn only_member(self) -> Option<&'static str> {
        match self {
            Form::Battery | Form::Clocked => Some("save.sram"),
            Form::Raw => Some("save.raw"),
            Form::BackupRam | Form::N64 | Form::Dreamcast => None,
        }
    }
}

/// RomM's platform slugs that have a neutral form.
fn form_of(platform_slug: &str) -> Option<Form> {
    Some(match platform_slug {
        "nes" | "famicom" | "snes" | "sfam" | "genesis" | "sms" | "gamegear" | "sega32" => Form::Battery,
        "gb" | "gbc" | "gba" => Form::Clocked,
        "n64" => Form::N64,
        "nds" | "jaguar" | "lynx" | "neo-geo-pocket" | "neo-geo-pocket-color" | "wonderswan" | "wonderswan-color" | "pokemon-mini" => Form::Raw,
        "segacd" | "saturn" => Form::BackupRam,
        "dc" => Form::Dreamcast,
        _ => return None,
    })
}

/// Platforms RomM has no neutral form for yet: it refuses a neutral unit of one outright ("push it as native").
fn has_no_neutral_form(platform_slug: &str) -> bool {
    matches!(platform_slug, "fds" | "arcade")
}

/// Why RomM refuses a unit. `Display` is its wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NoForm(String),
    Stray { platform: String, names: Vec<String> },
    NoSave(String),
    NotSingle,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoForm(p) => write!(f, "{p} has no neutral form yet; push it as native"),
            Refusal::Stray { platform, names } => write!(f, "{} isn't a neutral member name for {platform}", names.join(", ")),
            Refusal::NoSave(p) => write!(f, "the unit holds no save for {p}"),
            Refusal::NotSingle => write!(f, "a SINGLE unit holds exactly one member"),
        }
    }
}

/// Would RomM take a neutral unit of this shape and these member names for `platform_slug`? `members` are the
/// zip's file entries, or the upload's file name for a `Single` unit.
pub fn check(platform_slug: &str, shape: Shape, members: &[&str]) -> Result<(), Refusal> {
    if has_no_neutral_form(platform_slug) {
        return Err(Refusal::NoForm(platform_slug.into()));
    }
    let Some(form) = form_of(platform_slug) else { return Ok(()) };
    let mut strays: Vec<String> = members.iter().filter(|n| !form.allows(n)).map(|n| n.to_string()).collect();
    if !strays.is_empty() {
        strays.sort();
        return Err(Refusal::Stray { platform: platform_slug.into(), names: strays });
    }
    if !members.iter().any(|n| form.is_save(n)) {
        return Err(Refusal::NoSave(platform_slug.into()));
    }
    if shape == Shape::Single && members.len() != 1 {
        return Err(Refusal::NotSingle);
    }
    Ok(())
}

/// The file name a unit Sigil built is pushed under.
///
/// An archive's name is not looked at (its entries are), so it keeps `game_named`, the name this app has always
/// used (`<rom name>.<extension>`). A single file is judged by its name, so:
///
/// * where Sigil's own name for it is one RomM takes, that is the name: a card's (`backup.ram`, `vmu_A1.bin`),
///   which is also what Argosy sends;
/// * else, for a platform with exactly one possible member, that member (a Game Boy cart's raw save, which Sigil
///   calls `Game.srm`, goes up as `save.sram`);
/// * else `game_named`, and the server has its say.
///
/// A platform RomM has no neutral form for is not checked there, and keeps `game_named`.
pub fn upload_name(platform_slug: &str, shape: Shape, artifact: &str, game_named: &str) -> String {
    if shape != Shape::Single {
        return game_named.to_string();
    }
    let Some(form) = form_of(platform_slug) else { return game_named.to_string() };
    if check(platform_slug, shape, &[artifact]).is_ok() {
        return artifact.to_string();
    }
    form.only_member().unwrap_or(game_named).to_string()
}
