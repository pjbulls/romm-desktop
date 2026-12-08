#!/usr/bin/env python3
"""Runs RomM's real `check_neutral_unit` (backend/handler/snapshots/neutral.py), for tests/neutral_names_tests.rs.

    romm_neutral_oracle.py <romm>/backend --generate > ../fixtures/romm_neutral_cases_beta2.json
        every platform RomM knows a neutral form for (and two it doesn't), against a spread of member names.
        Run it on the 5.5.0-beta.2 tag for `romm_neutral_cases_beta2.json` (beta.3 and master give the same file),
        and on the 5.5.0-beta.1 tag for `romm_neutral_cases_beta1.json` (the rules before the `<stem>.srm` name,
        which alpha.2 to beta.1 have). When the rules change again, add a file for the first release that has them.
    romm_neutral_oracle.py <romm>/backend < cases.jsonl
        one JSON object per line, {"platform": "dc", "shape": "SINGLE", "members": ["x.bin"]}, answered in kind

Nothing of RomM is copied: its `utils/platform_slugs.py` (an enum, no imports) and `neutral.py` are loaded from
the checkout it is pointed at. Only `models.assets.SaveShape`, which pulls in the database layer there, is
stood in for by the same three-value enum.
"""
import enum, importlib.util, json, sys, types

ROMM = sys.argv[1]


class SaveShape(enum.StrEnum):
    SINGLE = "SINGLE"
    MULTI = "MULTI"
    FOLDER = "FOLDER"


models, assets = types.ModuleType("models"), types.ModuleType("models.assets")
assets.SaveShape = SaveShape
sys.modules["models"], sys.modules["models.assets"] = models, assets


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


sys.modules["utils"] = types.ModuleType("utils")
load("utils.platform_slugs", f"{ROMM}/utils/platform_slugs.py")
neutral = load("neutral", f"{ROMM}/handler/snapshots/neutral.py")


def answer(platform, shape, members):
    """'ok', or which refusal: stray (a name that isn't the form's), nosave, single (SINGLE with !=1 members), noform."""
    try:
        neutral.check_neutral_unit(platform, SaveShape(shape), members)
        return "ok"
    except neutral.NeutralUnitRejected as e:
        msg = str(e)
        if "has no neutral form" in msg: return "noform"
        if "isn't a neutral member name" in msg: return "stray"
        if "holds no save" in msg: return "nosave"
        if "exactly one member" in msg: return "single"
        raise


NAMES = [
    "save.sram", "clock.rtc", "save.raw", "backup.ram", "cart.ram", "eeprom", "pak1", "pak2", "pak3", "pak4",
    "sram", "flash", "vmu_A1.bin", "vmu_D2.bin", "vmu_E1.bin", "vmu_A3.bin", "Game.srm", "dir/save.sram",
    # What a cart's single-file unit is named after the content (RomM took `<stem>.srm` for some platforms in
    # #5643), and the near misses of that rule: no stem, a folder, another case, another extension.
    "My Game.srm", ".srm", "dir/Game.srm", "Game.SRM", "Game.sav",
]
COMBOS = [
    ("MULTI", ["save.sram", "clock.rtc"]), ("SINGLE", ["save.sram", "clock.rtc"]), ("MULTI", ["clock.rtc", "Game.rtc"]),
    ("MULTI", ["backup.ram", "cart.ram"]), ("MULTI", ["pak1", "pak2", "sram"]), ("MULTI", ["vmu_A1.bin", "vmu_B2.bin"]),
    ("SINGLE", ["pak1", "pak2"]), ("MULTI", []),
]

if "--generate" in sys.argv:
    forms = sorted(str(p) for p in neutral.NEUTRAL_FORMS)
    platforms = forms + sorted(str(p) for p in neutral.NO_NEUTRAL_FORM) + ["psx", "ps2"]
    print("[")
    rows = []
    for p in platforms:
        # Each name as the one member of either shape: a SINGLE unit is judged by its one name, which is where
        # RomM's rules have moved, so a name tried only as MULTI would hide a change to them.
        for n in NAMES:
            for shape in ("MULTI", "SINGLE"):
                rows.append((p, shape, [n]))
        for shape, members in COMBOS:
            rows.append((p, shape, members))
    for i, (p, shape, members) in enumerate(rows):
        sep = "," if i < len(rows) - 1 else ""
        print(f"  {json.dumps([p, shape, members, answer(p, shape, members)], separators=(', ', ': '))}{sep}")
    print("]")
else:
    for line in sys.stdin:
        if line.strip():
            c = json.loads(line)
            print(json.dumps({"result": answer(c["platform"], c["shape"], c["members"])}))
