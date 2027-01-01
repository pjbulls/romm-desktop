//! Which memory cards DuckStation and PCSX2 are set to use for a game: their own folders, the game's own
//! settings, and for DuckStation the card it named after its database's title.

use std::path::{Path, PathBuf};

use super::{ini_section, read, settings};
use crate::unit::{self, Cards, Identity, Moved};

pub(super) struct Setup {
    pub options: Vec<(String, String)>,
    pub moved: Vec<Moved>,
    pub cards: Cards,
}

const CARD_TYPES: &[&str] = &["PerGameTitle", "PerGame", "PerGameFileTitle", "Shared"];
const DUCKSTATION_KEYS: &[(&str, Option<&[&str]>)] = &[("Card1Type", Some(CARD_TYPES)), ("Card2Type", Some(CARD_TYPES))];
const DUCKSTATION_DEFAULTS: &[(&str, &str)] = &[("Card1Type", "PerGameTitle"), ("Card2Type", "None")];
const PCSX2_KEYS: &[(&str, Option<&[&str]>)] = &[("Slot1_Filename", None), ("Slot2_Filename", None)];
const PCSX2_DEFAULTS: &[(&str, &str)] = &[("Slot1_Filename", "Mcd001.ps2"), ("Slot2_Filename", "Mcd002.ps2")];

pub(super) fn duckstation(root: &Path, id: &Identity, content_name: &str) -> Setup {
    let text = read(&root.join("settings.ini")).unwrap_or_default();
    let memory = ini_section(&text, "MemoryCards");
    let dir = folder(root, memory.get("Directory"), "memcards");
    let mut setup = Setup { options: settings(&text, "MemoryCards", DUCKSTATION_KEYS), moved: moved_cards(root, &dir), cards: Cards::default() };
    let serial = id.title_id.as_str();
    if serial.is_empty() {
        return setup;
    }

    let games = folder(root, ini_section(&text, "Folders").get("GameSettings"), "gamesettings");
    let game = read(&games.join(format!("{serial}.ini"))).unwrap_or_default();
    setup.cards.own = overlay(&mut setup.options, settings(&game, "MemoryCards", DUCKSTATION_KEYS), DUCKSTATION_DEFAULTS);

    // The raw value: `None` and `NonPersistent` aren't passed to Sigil, and leave no card to look for.
    let card1 = ini_section(&game, "MemoryCards").remove("Card1Type").or_else(|| memory.get("Card1Type").cloned());
    if card1.is_some_and(|kind| !kind.is_empty() && kind != "PerGameTitle") {
        return setup;
    }
    let Some(stem) = Path::new(content_name).file_stem().and_then(|s| s.to_str()) else { return setup };
    match title_card(&dir, stem, serial, memory.get("Card1Path").map_or("", String::as_str)) {
        Ok(Some(title)) => {
            setup.cards.content_name = Some(format!("{title}.mcd"));
            setup.cards.own.push(format!("{title}_1.mcd"));
        }
        Ok(None) => {}
        Err(why) => setup.cards.unclear = Some(why),
    }
    setup
}

/// DuckStation's default names a card after its database's title for the game, which the ROM's name needn't
/// match. Such a card is known by the saves on it. A card named after the ROM is also what this app wrote when
/// it knew of no other, so one under another name wins over it.
fn title_card(dir: &Path, stem: &str, serial: &str, shared: &str) -> Result<Option<String>, String> {
    let shared = Path::new(shared).file_name().and_then(|n| n.to_str());
    let mut titles: Vec<String> = file_names(dir)
        .into_iter()
        .filter(|name| name != "shared_card_1.mcd" && Some(name.as_str()) != shared)
        .filter(|name| {
            name.strip_suffix("_1.mcd").is_some_and(|title| title != stem)
                && unit::card_owners(&dir.join(name)).iter().any(|owner| owner.eq_ignore_ascii_case(serial))
        })
        .collect();
    if titles.len() > 1 {
        return Err(format!(
            "DuckStation has several memory cards with saves for this game ({}), so none was synced. \
             Move away the ones it doesn't use, then sync again",
            titles.join(", ")
        ));
    }
    Ok(titles.pop().and_then(|name| name.strip_suffix("_1.mcd").map(str::to_string)))
}

pub(super) fn pcsx2(root: &Path, id: &Identity) -> Setup {
    let text = read(&root.join("inis/PCSX2.ini")).unwrap_or_default();
    let folders = ini_section(&text, "Folders");
    let dir = folder(root, folders.get("MemoryCards"), "memcards");
    let mut setup = Setup { options: settings(&text, "MemoryCards", PCSX2_KEYS), moved: moved_cards(root, &dir), cards: Cards::default() };
    match pcsx2_game_cards(&folder(root, folders.get("GameSettings"), "gamesettings"), &id.title_id) {
        Ok(own) => setup.cards.own = overlay(&mut setup.options, own, PCSX2_DEFAULTS),
        Err(why) => setup.cards.unclear = Some(why),
    }
    setup
}

/// The cards `<serial>_<crc>.ini` names for this game. The disc's CRC isn't known here, so revisions that share
/// a serial have to agree.
fn pcsx2_game_cards(dir: &Path, serial: &str) -> Result<Vec<(String, String)>, String> {
    if serial.is_empty() {
        return Ok(Vec::new());
    }
    let is_ours = |name: &str| {
        name.strip_suffix(".ini").and_then(|n| n.rsplit_once('_')).is_some_and(|(s, crc)| {
            s.eq_ignore_ascii_case(serial) && crc.len() == 8 && crc.bytes().all(|b| b.is_ascii_hexdigit())
        })
    };
    let mut found: Option<Vec<(String, String)>> = None;
    for name in file_names(dir).into_iter().filter(|n| is_ours(n)) {
        let cards = settings(&read(&dir.join(name)).unwrap_or_default(), "MemoryCards", PCSX2_KEYS);
        if found.as_ref().is_some_and(|other| *other != cards) {
            return Err(format!("PCSX2 has settings files for {serial} that name different memory cards, so its saves were left alone"));
        }
        found = Some(cards);
    }
    Ok(found.unwrap_or_default())
}

/// A folder setting as both emulators read one: a relative path is under the data folder.
fn folder(root: &Path, value: Option<&String>, default: &str) -> PathBuf {
    root.join(value.map(String::as_str).filter(|v| !v.is_empty()).unwrap_or(default))
}

/// Where the layouts' `memcards/` is, when the emulator keeps its cards elsewhere.
fn moved_cards(root: &Path, dir: &Path) -> Vec<Moved> {
    if dir == root.join("memcards") {
        return Vec::new();
    }
    vec![Moved { prefix: "memcards", folder: dir.to_path_buf(), sub: "" }]
}

/// Lays a game's own settings over the emulator's, and returns those that change what it would otherwise use.
fn overlay(options: &mut Vec<(String, String)>, game: Vec<(String, String)>, defaults: &[(&str, &str)]) -> Vec<String> {
    let mut changed = Vec::new();
    for (key, value) in game {
        let usual = options
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
            .or_else(|| defaults.iter().find(|(k, _)| *k == key).map(|(_, v)| *v));
        if usual != Some(value.as_str()) {
            options.retain(|(k, _)| *k != key);
            changed.push(format!("{key}={value}"));
            options.push((key, value));
        }
    }
    changed
}

fn file_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries.flatten().filter(|e| e.path().is_file()).filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    names
}
