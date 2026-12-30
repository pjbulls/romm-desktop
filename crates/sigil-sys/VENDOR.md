# Vendored argosy-sigil

`vendor/argosy-sigil/` is [argosy-sigil](https://github.com/rommapp/argosy-sigil), unmodified, at the
commit [Argosy](https://github.com/rommapp/argosy-launcher) pins as its `sigil` submodule. It is the
library Argosy uses to decide what a game's save is and to put one back, so using the same code is
what makes saves written here restorable in Argosy and the other way round.

The exact revisions (Sigil, plus the libchdr and tiny-AES-c it bundles) are in `vendor/PINNED`.

## What is copied

Only what `build.rs` compiles: Sigil's `src/` and `include/`, libchdr's five sources with the zlib,
zstd (decompressor only) and lzma it bundles, and tiny-AES-c. Their licence files travel with them.
Nothing is edited; `build.rs` mirrors Sigil's `CMakeLists.txt` (same sources, definitions, include
paths) into one static library, so a plain C compiler is the only extra build requirement.

## Updating

Bump to whatever commit Argosy pins (its `.gitmodules`/gitlink for `sigil`):

```sh
crates/sigil-sys/scripts/update-vendor.sh <commit>
crates/sigil-sys/scripts/check-sigil-layout.sh      # prints the struct sizes/offsets
cargo test -p sigil-sys -p romm-core
```

**REMOVE-WITH-SIGIL-bce368c:** when bumping to `bce368c` or later, remove the temporary PSP install
guard and its tests in the same change. The steps are in `DESIGN.md`, under "Temporary PSP install
guard". `cargo test` fails on `psp_install_guard_tests` until you do.

`check-sigil-layout.sh` compiles a C probe against the vendored `sigil.h`. If any number differs from
the asserts in `src/lib.rs`, the header changed shape: update the Rust structs to match *first*. The
reference hashes in `crates/romm-core/tests/` (`PSP_HASH`, `GC_HASH`, ...) are what Sigil's `collect`
returned for the same fixtures; a Sigil change that alters a unit's wire format changes them, and that
is exactly the signal wanted (a unit-shape change breaks every save already on a server, so Sigil
only does it with a compatible reader).

## Notes from the `ef9b51e` bump

* **Struct growth.** `sigil_sync_request` and `sigil_sync_result` grew at the end (`write_at`, `maker_profile`).
  A request is sent as V1, which Sigil accepts and reads only up to where `write_at` would start; a result is
  allocated by Sigil and only viewed from Rust, so a Rust struct that stops short of a new field is harmless, and
  a longer one is only a mirror. The layout asserts in `src/lib.rs` follow `check-sigil-layout.sh`.
* **Identity.** From `ae27ad2` Sigil's identity for a unit with one non-clock member is that member's hash, which is
  what RomM computes (`zip_identity_hash`). Before it a Game Boy clock cart's identity was never RomM's, so the clock
  ticking looked like a change to the save. `tests/identity_tests.rs` checks it against a real Sigil call.
* **New layouts.** Sigil now has GBA (`mgba`, `gpsp`, `vba_next`), NDS (`melonds`, `desmume`), Genesis family
  (`genesis_plus_gx`, `picodrive`), Xbox and Xbox 360 layouts. None is unit-routed in `route.rs`, so those games
  still travel as plain files, and a neutral save another client pushed for one is refused (`readable_save`) instead
  of being written as a plain save file. Adding a core to `RETROARCH_UNIT_CORES` is what lets this app take them.
* **New third-party code.** Sigil's Xbox qcow2/FATX code is MIT, ported from MMagTech/cabinetos; its notice is in
  `vendor/argosy-sigil/licenses/cabinetos-MIT.txt`. This app has qcow2/FATX code of its own (`src/xbox/`), so the two
  now overlap.

## Notes from the `8dab141` bump

From `8a2ed92` (26 commits; libchdr and tiny-AES-c did not move).

* **`sigil_save_request` grew in the middle of everything.** `n64_goodname` is appended to it, and it is
  embedded as `save` in `sigil_sync_request`, so every `sync_request` field after `save` moved up 8 bytes
  (`game_ids` 120 -> 128, ..., `repair` 224 -> 232). Unlike the `write_at`/`maker_profile` growth above, which
  sits at the *end* of its struct and is only read for a newer `struct_version`, this one is read whatever the
  version (the save request is still `SIGIL_SAVE_REQUEST_V1`). A Rust struct without the field would hand Sigil
  every later field at the wrong offset, so `sigil_save_request` has to match C exactly. Left unset (null) it
  changes nothing for the cores we route. `sigil_sync_request` also gained `write_from` (V3) and
  `sigil_sync_result` gained `unit_size` (V3); requests are still sent as V1, which Sigil still accepts.
  `tests/layout_probe.c` now prints those fields too, so the asserts in `src/lib.rs` come from it in full.
* **zlib is prefixed.** Sigil's CMake now defines `Z_PREFIX` on its bundled zlib (PUBLIC) and renames
  `z_errmsg` to `sigil_z_errmsg`, so an application that links another zlib keeps its own. `build.rs` mirrors
  both. `nm` on the built library should show `z_inflate`, `z_deflate`, `z_crc32`, and no bare `inflate`.
* **New sources.** `io_gz.c`, `inflate_seek.c`, `sync_cdi.c`, `zip_stream.c`. `build.rs` compiles every `src/*.c`,
  so nothing to add, but a new file there that CMake lists *conditionally* would need a look.
* **3DS extdata is uppercase hex.** Sigil now looks for `extdata/00000000/000017C4`, the name Azahar formats
  (`GetExtSaveDataPath`); before, it looked for lowercase, which a case-sensitive filesystem would never match
  against a real Azahar install. The `azahar_sdmc` fixture and the restore expectation in `unit_tests.rs` follow.
  The unit's own entry names still use the lowercase save id (`00040000/0017c400/extdata/user.bin`).
* **Units are deflated now.** Every zip unit Sigil writes deflates its files. Hashes cover the files' bytes and
  not the zip's, so no reference hash changed (`PSP_HASH`, `GC_HASH`, the Azahar hash, `identity_tests`).
* **Not used here yet:** the streaming API (`sigil_collect_to`, `sigil_restore_from`, `sigil_unit_sink`,
  `write_from`) for saves too big for memory, `sigil_result_from_id`, and the new CD-i, ARMSX1 and mupen64plus
  goodname handling. None is routed in `route.rs`.

## Notes from the `d65cddd` bump

From `7d2e26b` (Argosy 3.12.0's pin).

* **The result grew to V7.** `sigil_result` gained `xbox_signature_key` (kept in a game's identity), N64 names for
  Gopher64, a header title, and Genesis backup-RAM and disc-number fields. Requests are unchanged.
* **Xbox re-signing.** `src/xbox_seal_shim.c`, outside `vendor/`, wraps `sigil_xbox_reseal` from the internal header
  `src/xbox_seal.h`, so check it compiles and that `xbox/seal.rs`'s tests pass after a bump. It guards one case the
  function doesn't: with no destination drive key it would write an uninitialised value over locked signatures.
* **Not used:** Sigil's Xbox units (`UDATA/<id>/...`), which are not the layout Argosy uploads for hakuX, and its
  drive reader and writer; `xbox/` keeps its own.

## Notes from the `7d2e26b` bump

From `8dab141` (77 commits, sigil 2.0; libchdr and tiny-AES-c did not move). Sigil's `docs/migrating-to-v2.md`
has the whole list. What reached this repo:

* **One request and result layout.** Sync calls take only `SIGIL_SYNC_REQUEST_V5`. `mode` is gone and restore
  always behaves as the old unmanaged one, which is what this app asked for. `holding` and companion units are
  gone (neither was used). `build.rs` now says version 2.0.0.
* **One-file saves travel raw.** A lone N64 save type is named `eeprom`, `pakN`, `sram` or `flash`, and no longer
  zipped. Sigil reads a pak's slot, a VMU's port and a cartridge volume from the stored name, so restore is passed
  the server's `file_name` as `unit_name`, and a slot upload keeps a name for a non-default place instead of the game's
  (`neutral::names_a_place`). A state from the old pin still reads as unchanged.
* **Empty folders** travel on profile layouts (Mario Kart 7 on 3DS wants its two): `unit.rs` lists them with a
  trailing `/`, as `sigil_save_folder_open` does, and restore makes them through `make_dir`.
* **Not taken up yet:** `rename` (all-or-nothing restore), `sigil_extract_discs` for `game_ids`, `other_ids` and companions.
  Saturn and Sega CD discs are now identified by product number.

## What is still mirrored by hand

Sigil decides what a save *is*. Which emulator and core uses which layout, what the server is told, and
which emulator settings to read are Argosy's choices, mirrored here in `crates/romm-core/src/route.rs`
and `sync.rs`. They are small, but they can drift. When bumping the pin, compare against Argosy's
`app/src/main/kotlin/com/nendo/argosy/data/sync/platform/SigilSaveHandler.kt` and
`data/emulator/EmulatorRegistry.kt`:

* `RETROARCH_UNIT_CORES` (route.rs) vs. Argosy's libretro layout table: which cores travel as units.
  `crates/romm-core/src/route/table_tests.rs` holds Argosy's table (`ARGOSY_LIBRETRO_LAYOUTS`, with the commit it
  was read at) beside this one and fails on any difference that isn't named there as on purpose. Replace the
  recorded table with Argosy's new one, and the failures are what to decide. Until a core is routed here it is a
  plain save file, which refuses a neutral save (`readable_save`) instead of writing it.
* The member names a neutral unit is pushed with, which RomM checks (`check_neutral_unit`, ported in `src/neutral.rs`).
  `tests/neutral_names_tests.rs` replays 700 cases from RomM's own code and puts real Sigil units for Game Boy,
  N64 and Dreamcast through the same rule; it also fails if the vendored Sigil stops spelling a name RomM expects.
  After a RomM change to those rules, regenerate the cases with `tests/tools/romm_neutral_oracle.py`
  (its docstring has the command), and look at what fails.
  RomM's 5.5.3 rules (not released when recorded) drop the member names and refuse only an empty unit, or one for
  FDS or arcade. The port stays at 5.5.2's rules, which are stricter, so the names still pass both; the same test
  file checks that. 5.5.3 also refuses (422) a one-file native save that the named core can't read, which is shown
  to the person as RomM words it.
* The standalone layout ids and the settings read for them (`Card1Type`, `SlotA`, `Slot1_Filename`, ...).
* The `emulator` label rule (`toServerEmulator`): core name for RetroArch, emulator id otherwise.
* Whether Argosy still runs Sigil unmanaged, and how it claims unowned saves (`claimNewSaves`).

## Why `v1.0.0` is not the pin

Sigil has a `v1.0.0` tag, but Argosy pins a later commit that includes identification fixes (Wii disc
ids through ISO/WBFS/WIA/RVZ, 3DS CIA ids, PS2 CSO/ZSO, PSX/Dreamcast cue sheets). Matching Argosy means
matching its pin; move to a tag once Argosy does.

## Licences

Sigil is MPL-2.0 (file-level copyleft), which is compatible with this project's GPL-3.0-or-later
through MPL-2.0 §3.3; the vendored files stay under their own licences (`vendor/argosy-sigil/LICENSE`,
`licenses/`, and each bundled library's). Sigil's `TRADEMARKS.md` asks that bindings be named
`sigil-<language>`-style and not imply endorsement: this crate is `sigil-sys` and a binding, not a fork.
