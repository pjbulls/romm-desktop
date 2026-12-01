"""The fake RomM the e2e drivers run the real app against: a library (covers, a slow ROM download, several
versions of one game, RetroAchievements) on top of the protocol in `tests/fake_romm.py`.

    mock_romm.py [port] [log file]
"""
import hashlib, io, os, re, sys, time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from fake_romm import FakeRomm, SCOPES, serve

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 18766
LOG = sys.argv[2] if len(sys.argv) > 2 else "/tmp/e2e/server.log"
BIOS = b"FAKE-PS1-BIOS-IMAGE"

def rom_header(rom_id):
    if rom_id != 7:
        return b''
    h = bytearray(0x20)
    h[0:6] = b'GALE01'
    h[0x1C:0x20] = (0xC2339F3D).to_bytes(4, 'big')
    return bytes(h)

def mkrom(i, name, plat, slug, fs_stem=None):
    fs = (fs_stem or name.replace(':', '')) + {'ngc': '.iso', 'psx': '.cue', 'psp': '.iso'}[slug]
    return dict(id=i, name=name, fs_name=fs, fs_name_no_ext=fs.rsplit('.', 1)[0], fs_size_bytes=2_000_000, platform_id=plat,
                platform_slug=slug, platform_fs_slug=slug, has_multiple_files=False, files=[],
                path_cover_small=f"/assets/romm/resources/roms/{plat}/{i}/cover/small.png?ts=1")
ROMS = [mkrom(7, "Super Smash Bros. Melee", 1, 'ngc')]
for n in range(1, 62):
    ROMS.append(mkrom(1000 + n, f"GameCube Title {n:02d}", 1, 'ngc'))
SPYRO = {103: "Spyro the Dragon (USA)", 113: "Spyro the Dragon (Europe) (En,Fr,De)", 123: "Spyro the Dragon (Japan)"}
SPYRO_PRIMARY = 103
ROMS += [mkrom(101, "Final Fantasy VII", 2, 'psx'), mkrom(102, "Crash Bandicoot", 2, 'psx'),
         *[mkrom(i, "Spyro the Dragon", 2, 'psx', fs_stem=stem) for i, stem in SPYRO.items()],
         mkrom(201, "Daxter", 3, 'psp'), mkrom(202, "Lumines", 3, 'psp')]
ROMS.sort(key=lambda r: (r['name'].lower(), r['id']))
for r in ROMS:
    r['fs_size_bytes'] = {113: 3_145_728, 123: 1_048_576}.get(r['id'], r['fs_size_bytes'])
for r in ROMS:
    r['sibling_roms'] = [dict(id=i, name=r['name'], fs_name_no_tags="Spyro the Dragon", fs_name_no_ext=stem, is_main_sibling=(i == SPYRO_PRIMARY))
                         for i, stem in SPYRO.items() if r['id'] in SPYRO and i != r['id']]

def _badge(n, lock=False): return f"/assets/romm/resources/roms/1/7/retroachievements/badges/{n}{'_lock' if lock else ''}.png"
RA_ACHIEVEMENTS = [
    dict(ra_id=9000 + i, title=t, description=d, points=pts, badge_id=str(10000 + i), badge_path=_badge(10000 + i), badge_path_lock=_badge(10000 + i, True),
         display_order=i, type=k, num_awarded=100, num_awarded_hardcore=50)
    for i, (t, d, pts, k) in enumerate([("First Blood", "Win your first match", 5, "progression"),
                                        ("Green Hill Clear", "Finish Adventure Mode", 10, "win_condition"),
                                        ("Secret Stage", "Find the hidden stage", 25, "missable")], start=1)]
for r in ROMS:
    if r['id'] == 7:
        r['ra_id'] = 1
        r['merged_ra_metadata'] = dict(first_release_date=1, genres=[], companies=[], hash_match=True, achievements=RA_ACHIEVEMENTS)
ME = dict(id=1, username='e2e', email=None, enabled=True, role='admin', oauth_scopes=SCOPES, avatar_path='', ra_username='e2e_ra',
          ra_progression=dict(total=1, results=[dict(rom_ra_id=1, max_possible=3, num_awarded=1, num_awarded_hardcore=1,
                                                      most_recent_awarded_date='2026-03-04 05:06:07', highest_award_kind=None,
                                                      earned_achievements=[dict(id='10002', date='2026-03-04 05:06:07', date_hardcore='2026-03-04 05:06:07')])]))
PLATS = [
  dict(id=1, slug='ngc', fs_slug='ngc', name='GameCube', rom_count=sum(r['platform_id'] == 1 for r in ROMS), firmware=[]),
  dict(id=2, slug='psx', fs_slug='psx', name='PlayStation', rom_count=5,
       firmware=[dict(id=9, platform_id=2, file_name='scph5501.bin', file_size_bytes=len(BIOS), md5_hash=hashlib.md5(BIOS).hexdigest(), is_verified=True, missing_from_fs=False)]),
  dict(id=3, slug='psp', fs_slug='psp', name='PlayStation Portable', rom_count=2, firmware=[]),
]


def cover_png(rid):
    from PIL import Image, ImageDraw
    h = (rid * 47) % 360
    img = Image.new('RGB', (300, 400))
    px = img.load()
    for y in range(400):
        for x in range(300):
            px[x, y] = (int(40 + 60 * y / 400), int(30 + (h % 90)), int(90 + 100 * (x / 300)))
    d = ImageDraw.Draw(img)
    d.rectangle((20, 20, 280, 380), outline=(255, 255, 255), width=3)
    d.text((40, 180), f"#{rid}", fill=(255, 255, 255))
    buf = io.BytesIO(); img.save(buf, 'PNG'); return buf.getvalue()


class E2E(FakeRomm):
    token = "rmm_e2etoken"
    firmware = {9: ("scph5501.bin", BIOS)}

    def get_extra(self, p, q):
        if p == "/api/platforms":
            return self.send(200, PLATS)
        if p == "/api/users/me":
            return self.send(200, ME)
        if p == "/api/roms":
            grouped = q.get("group_by_meta_id") == "true"
            items = [r for r in ROMS if ("platform_ids" not in q or str(r["platform_id"]) == q["platform_ids"])
                     and (not q.get("search_term") or q["search_term"].lower() in r["name"].lower())
                     and not (grouped and r["id"] in SPYRO and r["id"] != SPYRO_PRIMARY)]
            off, lim = int(q.get("offset", 0)), int(q.get("limit", 50))
            return self.send(200, dict(items=items[off:off + lim], total=len(items), limit=lim, offset=off))
        m = re.match(r"/api/roms/(\d+)$", p)
        if m:
            return self.send(200, next(r for r in ROMS if r["id"] == int(m.group(1))))
        m = re.match(r"/api/roms/(\d+)/content/", p)
        if m:
            # Slowly, in twenty pieces, so the progress UI has something to show.
            total = 2_000_000
            self.send_response(200)
            self.send_header("Content-Length", str(total))
            self.end_headers()
            chunk, head = total // 20, rom_header(int(m.group(1)))
            for n in range(20):
                self.wfile.write((head + b"R" * (chunk - len(head))) if n == 0 else b"R" * chunk)
                self.wfile.flush()
                time.sleep(0.05)
            return True
        if p.startswith("/assets/") and "/retroachievements/badges/" in p:
            return self.send(200, raw=cover_png(7), ctype="image/png")
        if p.startswith("/assets/"):
            rid = int(re.search(r"/(\d+)/cover/", p).group(1))
            return self.send(200, raw=cover_png(rid), ctype="image/png")

    def post_extra(self, p, q, body):
        if re.match(r"/api/users/\d+/ra/refresh$", p):
            return self.send(403, {"detail": "Forbidden"})


serve(E2E, PORT, LOG)
