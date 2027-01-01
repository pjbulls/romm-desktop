use romm_core::saves::md5_bytes;
use romm_core::unit::{collect, identify, Route};

fn clock_cart(path: &std::path::Path) {
    let mut rom = vec![0u8; 0x8000];
    rom[0x134..0x13C].copy_from_slice(b"CLOCKCRT");
    rom[0x147] = 0x10;
    rom[0x148] = 0x00; // 32 KiB ROM
    rom[0x149] = 0x03; // 32 KiB RAM
    let mut x = 0u8;
    for b in &rom[0x134..=0x14C] {
        x = x.wrapping_sub(*b).wrapping_sub(1);
    }
    rom[0x14D] = x;
    std::fs::write(path, rom).unwrap();
}

#[test]
fn a_clock_carts_identity_is_the_hash_of_its_save_ram_as_romm_computes_it() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("Game.gb");
    clock_cart(&rom);
    let saves = t.path().join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let sram: Vec<u8> = (0..0x8000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(saves.join("Game.srm"), &sram).unwrap();
    std::fs::write(saves.join("Game.rtc"), [3u8; 48]).unwrap();

    let id = identify(&rom, "gb");
    assert_eq!(id.platform, "gb");
    let route = Route { layout: "gambatte".into(), platform: "gb".into(), root: saves.clone(), options: vec![], sd_card: None, profile: None, moved: vec![], cards: Default::default() };
    let unit = collect(&route, &id, "Game.gb", None).expect("collect").expect("a unit: there is a save");

    assert_eq!(unit.identity_hash, md5_bytes(&sram), "RomM would hash the save RAM alone, the clock set aside");

    std::fs::write(saves.join("Game.rtc"), [9u8; 48]).unwrap();
    let ticked = collect(&route, &id, "Game.gb", None).unwrap().unwrap();
    assert_ne!(ticked.content_hash, unit.content_hash, "the clock is in the unit");
    assert_eq!(ticked.identity_hash, unit.identity_hash, "and not in what makes it a different save");
}
