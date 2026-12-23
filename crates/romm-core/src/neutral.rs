use crate::unit::Shape;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Battery,
    SegaCart,
    Clocked,
    Raw,
    Ds,
    BackupRam,
    N64,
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

    fn is_save(self, name: &str) -> bool {
        match self {
            Form::Clocked => name == "save.sram",
            other => other.allows(name),
        }
    }

    fn only_member(self) -> Option<&'static str> {
        match self {
            Form::Battery | Form::SegaCart | Form::Clocked => Some("save.sram"),
            Form::Raw | Form::Ds => Some("save.raw"),
            Form::BackupRam | Form::N64 | Form::Dreamcast => None,
        }
    }

    fn takes_stem_srm(self) -> bool {
        matches!(self, Form::SegaCart | Form::Clocked | Form::Ds)
    }
}

fn is_stem_srm(name: &str) -> bool {
    name.strip_suffix(".srm").is_some_and(|stem| !stem.is_empty() && !stem.contains('/'))
}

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

fn has_no_neutral_form(platform_slug: &str) -> bool {
    matches!(platform_slug, "fds" | "arcade")
}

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

pub fn check(platform_slug: &str, shape: Shape, members: &[&str]) -> Result<(), Refusal> {
    if has_no_neutral_form(platform_slug) {
        return Err(Refusal::NoForm(platform_slug.into()));
    }
    let Some(form) = form_of(platform_slug) else { return Ok(()) };
    let stem_srm = |n: &str| shape == Shape::Single && form.takes_stem_srm() && is_stem_srm(n);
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

/// Whether a one-file save would be restored somewhere else without this name. Sigil puts an unnamed one in pak 1,
/// port A1 or the main volume, so only the other N64 paks, VMUs and the backup cartridge depend on it.
pub fn names_a_place(name: &str) -> bool {
    let off_default = !matches!(name, "pak1" | "vmu_A1.bin" | "backup.ram");
    let placed = matches!(name, "pak2" | "pak3" | "pak4" | "cart.ram") || Form::Dreamcast.allows(name);
    off_default && placed
}

pub fn upload_name(platform_slug: &str, shape: Shape, artifact: &str, game_named: &str) -> String {
    if shape != Shape::Single {
        return game_named.to_string();
    }
    let Some(form) = form_of(platform_slug) else { return game_named.to_string() };
    if form.is_save(artifact) {
        return artifact.to_string();
    }
    form.only_member().unwrap_or(game_named).to_string()
}
