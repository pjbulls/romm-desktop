"""The fake RomM the CLI smoke scripts run against: one game (GameCube by default, a PSP one with
`SMOKE_GAME=psp`) and a PlayStation platform with a BIOS. The protocol is `tests/fake_romm.py`."""
import hashlib, os, struct, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from fake_romm import FakeRomm, serve

PORT, LOG = 18765, "/tmp/smoke/server.log"
BIOS = b"FAKE-PS1-BIOS"


def iso9660(files):
    S = 2048
    def both32(v): return struct.pack("<I", v) + struct.pack(">I", v)
    def both16(v): return struct.pack("<H", v) + struct.pack(">H", v)
    def rec(extent, size, is_dir, name):
        n = 33 + len(name); n += n % 2
        r = bytearray(n); r[0] = n; r[2:10] = both32(extent); r[10:18] = both32(size)
        r[18:25] = bytes([126, 1, 1, 0, 0, 0, 0]); r[25] = 2 if is_dir else 0; r[28:32] = both16(1)
        r[32] = len(name); r[33:33 + len(name)] = name
        return bytes(r)
    d = rec(18, S, True, b"\0") + rec(18, S, True, b"\1"); nxt = 19; placed = []
    for name, data in files:
        d += rec(nxt, len(data), False, name.encode() + b";1"); placed.append((nxt, data)); nxt += max(1, -(-len(data) // S))
    img = bytearray(nxt * S)
    p = 16 * S; img[p] = 1; img[p+1:p+6] = b"CD001"; img[p+6] = 1; img[p+8:p+72] = b" " * 64
    img[p+80:p+88] = both32(nxt); img[p+120:p+124] = both16(1); img[p+124:p+128] = both16(1); img[p+128:p+132] = both16(S)
    img[p+132:p+140] = both32(10); img[p+156:p+190] = rec(18, S, True, b"\0")[:34]; img[p+881] = 1
    t = 17 * S; img[t] = 0xFF; img[t+1:t+6] = b"CD001"; img[t+6] = 1
    img[18*S:18*S+len(d)] = d
    for e, data in placed: img[e*S:e*S+len(data)] = data
    return bytes(img)

GAME = os.environ.get("SMOKE_GAME", "ngc")
ROM_BYTES = b"FAKE-GC-ISO"
ROM = {"id": 7, "name": "Super Smash Bros. Melee", "fs_name": "Melee.iso", "fs_name_no_ext": "Melee", "fs_size_bytes": 11,
       "platform_id": 1, "platform_slug": "ngc", "platform_fs_slug": "ngc", "has_multiple_files": False, "files": []}
PLATS = [
  {"id": 1, "slug": "ngc", "fs_slug": "ngc", "name": "GameCube", "rom_count": 1, "firmware": []},
  {"id": 2, "slug": "psx", "fs_slug": "psx", "name": "PlayStation", "rom_count": 0,
   "firmware": [{"id": 9, "platform_id": 2, "file_name": "scph5501.bin", "file_size_bytes": len(BIOS),
                 "md5_hash": hashlib.md5(BIOS).hexdigest(), "is_verified": True, "missing_from_fs": False}]},
]

if GAME == "psp":
    ROM_BYTES = iso9660([("UMD_DATA.BIN", b"ULUS-10064|0000000000000000|0001|G")])
    ROM = {"id": 7, "name": "Crisis Core", "fs_name": "Crisis Core.iso", "fs_name_no_ext": "Crisis Core", "fs_size_bytes": len(ROM_BYTES),
           "platform_id": 3, "platform_slug": "psp", "platform_fs_slug": "psp", "has_multiple_files": False, "files": []}
    PLATS.append({"id": 3, "slug": "psp", "fs_slug": "psp", "name": "PSP", "rom_count": 1, "firmware": []})


class Smoke(FakeRomm):
    token = "rmm_smoketoken"
    firmware = {9: ("scph5501.bin", BIOS)}
    check_content_hash = True  # the CLI's own hash of what it uploads must be the one RomM computes

    def get_extra(self, path, query):
        if path == "/api/platforms":
            return self.send(200, PLATS)
        if path == "/api/roms":
            return self.send(200, {"items": [self.rom_json(ROM)], "total": 1, "limit": 50, "offset": 0})
        if path == "/api/roms/7":
            return self.send(200, self.rom_json(ROM))
        if path == "/api/roms/7/content/" + ROM["fs_name"]:
            return self.send(200, raw=ROM_BYTES)


serve(Smoke, PORT, LOG)
