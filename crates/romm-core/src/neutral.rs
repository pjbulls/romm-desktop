//! The member names RomM accepts in a neutral save unit, and what a unit is pushed under.
//!
//! A port of `check_neutral_unit` in RomM's `backend/handler/snapshots/neutral.py` (the rules came with save
//! channels in `8a1e6280b`). It is a copy of the server's contract and so can fall behind it:
//! `tests/neutral_names_tests.rs` replays the cases that `tests/tools/romm_neutral_oracle.py` got from RomM's own
//! code, and the same script regenerates them.
//!
//! There are two sets of rules, because RomM changed them after its last release (PR #5643, `0b1e449b0`: a
//! cartridge's single-file unit may be named `<stem>.srm` on the Sega cartridge platforms, the Game Boy family
//! and the DS). [`Rules::Beta1`] are those of 5.5.0-beta.1 (`ca8efb7a1`), which alpha.3 has too, and so of every
//! released 5.5; [`Rules::Current`] are RomM's master since (`5f3b983b7`). Each has its own recorded cases.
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
    /// `save.sram` (NES, SNES).
    Battery,
    /// `save.sram`; a single file may also be `<stem>.srm` under [`Rules::Current`] (Genesis, Master System,
    /// Game Gear, 32X).
    SegaCart,
    /// `save.sram`, and `clock.rtc` beside it; a single file may also be `<stem>.srm` under [`Rules::Current`]
    /// (Game Boy, Game Boy Color, GBA).
    Clocked,
    /// `save.raw` (Jaguar, Lynx, Neo Geo Pocket, WonderSwan, Pokemon Mini).
    Raw,
    /// `save.raw`; a single file may also be `<stem>.srm` under [`Rules::Current`] (NDS).
    Ds,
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
            Form::Battery | Form::SegaCart => name == "save.sram",
            Form::Clocked => matches!(name, "save.sram" | "clock.rtc"),
            Form::Raw | Form::Ds => name == "save.raw",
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
            Form::Battery | Form::SegaCart | Form::Clocked => Some("save.sram"),
            Form::Raw | Form::Ds => Some("save.raw"),
            Form::BackupRam | Form::N64 | Form::Dreamcast => None,
        }
    }

    /// Whether a single-file unit of this form may be named `<stem>.srm`, as Sigil names a cart's (RomM's
    /// `single` pattern `[^/]+\.srm`, which [`Rules::Current`] has and [`Rules::Beta1`] does not).
    fn takes_stem_srm(self) -> bool {
        matches!(self, Form::SegaCart | Form::Clocked | Form::Ds)
    }
}

/// `[^/]+\.srm`, matched against the whole name: some stem, no folder.
fn is_stem_srm(name: &str) -> bool {
    name.strip_suffix(".srm").is_some_and(|stem| !stem.is_empty() && !stem.contains('/'))
}

/// Which of RomM's two sets of rules a unit is checked under. See the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rules {
    /// RomM 5.5.0-beta.1 and every 5.5 before it: a single-file unit has the form's own names and no other.
    Beta1,
    /// RomM since PR #5643: also `<stem>.srm` as a single-file unit, on the platforms whose form has that pattern.
    Current,
}
/// RomM's platform slugs that have a neutral form.
fn form_of(platform_slug: &str) -> Option<Form> {
    Some(match platform_slug {
        "nes" | "famicom" | "snes" | "sfam" => Form::Battery,
        "genesis" | "sms" | "gamegear" | "sega32" => Form::SegaCart,
        "gb" | "gbc" | "gba" => Form::Clocked,
        "n64" => Form::N64,
        "nds" => Form::Ds,
        "jaguar" | "lynx" | "neo-geo-pocket" | "neo-geo-pocket-color" | "wonderswan" | "wonderswan-color" | "pokemon-mini" => Form::Raw,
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

/// Would RomM, as it is now, take a neutral unit of this shape and these member names for `platform_slug`?
/// `members` are the zip's file entries, or the upload's file name for a `Single` unit.
pub fn check(platform_slug: &str, shape: Shape, members: &[&str]) -> Result<(), Refusal> {
    check_under(Rules::Current, platform_slug, shape, members)
}

/// [`check`], under the rules of `rules`.
pub fn check_under(rules: Rules, platform_slug: &str, shape: Shape, members: &[&str]) -> Result<(), Refusal> {
    if has_no_neutral_form(platform_slug) {
        return Err(Refusal::NoForm(platform_slug.into()));
    }
    let Some(form) = form_of(platform_slug) else { return Ok(()) };
    // RomM's `single_name`: only a SINGLE unit, and only where the form has the pattern.
    let stem_srm = |n: &str| rules == Rules::Current && shape == Shape::Single && form.takes_stem_srm() && is_stem_srm(n);
    let mut strays: Vec<String> = members.iter().filter(|n| !form.allows(n) && !stem_srm(n)).map(|n| n.to_string()).collect();
    if !strays.is_empty() {
        strays.sort();
        return Err(Refusal::Stray { platform: platform_slug.into(), names: strays });
    }
    if !members.iter().any(|n| form.is_save(n) || stem_srm(n)) {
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
///
/// The names are chosen under [`Rules::Beta1`], not the newest: `<stem>.srm` as a single file (what Sigil calls a
/// cart's) is taken by RomM's master but by no release yet, and a name only master takes would be refused by a
/// 5.5.0-beta.1 server. The canonical names (`save.sram`, `save.raw`) are taken by both, so a Game Boy cart's
/// save still goes up as `save.sram`. This can move to [`Rules::Current`] once no server older than 5.5.0 final
/// needs serving; nothing needs it to.
pub fn upload_name(platform_slug: &str, shape: Shape, artifact: &str, game_named: &str) -> String {
    if shape != Shape::Single {
        return game_named.to_string();
    }
    let Some(form) = form_of(platform_slug) else { return game_named.to_string() };
    if check_under(Rules::Beta1, platform_slug, shape, &[artifact]).is_ok() {
        return artifact.to_string();
    }
    form.only_member().unwrap_or(game_named).to_string()
}
