"""The part of a fake RomM server that every test harness here needs.

`tests/smoke/mock_romm.py` (the CLI, two simulated devices) and `tests/e2e/mock_romm.py` (the real app under
WebDriver) used to be two copies of one server. What they share lives here: the pairing-code exchange, device
registration, saves, states, firmware, the device-sync negotiation, and the hash RomM puts on a save. What is
each harness's own (its token, its library, where ROM bytes come from, any extra route) is a subclass of
`FakeRomm`:

    class Server(FakeRomm):
        token = "rmm_sometoken"
        firmware = {9: ("scph5501.bin", BIOS)}
        def get_extra(self, path, query): ...    # return True once the response is sent
        def post_extra(self, path, query, body): ...

    serve(Server, port, log_path)

Two sync protocols are spoken, chosen with `FAKE_ROMM_PROTOCOL` (read once, when the server starts):

    legacy      (default) RomM before 5.5. The heartbeat has no SAVE_SYNC section; saves travel through the
                device-sync negotiation (`/api/sync/negotiate`, `/api/saves`, `.../complete`).
    snapshots   RomM 5.5. The heartbeat announces SAVE_SYNC, and saves travel as snapshots on channels
                (`/api/channels`, `/api/snapshots`, `/api/play-sessions`) with the 5.5 rules: a push names the
                snapshot it builds on and is refused with a conflict when the channel has moved, a hardcore save
                can't be replaced by a casual one unless approved, and content the server lacks is asked for.

A harness never has to ask which: the client reads the heartbeat and picks its engine, which is the point. The
first line of the log says which was served (`PROTOCOL snapshots`), so a script can check it ran the path it meant to.

The log is a contract, not just a debugging aid: the harness scripts grep it for what the server was sent
(`SAVE-UPLOAD slot=autosave` and `NEGOTIATE`/`COMPLETE` for the legacy protocol, `SNAPSHOT-UPLOAD`/`SNAPSHOT-CONFLICT`/
`PLAY-SESSIONS` for snapshots, `STATE-UPLOAD <name> emu=<id>`, `DEVICE`, `GET /api/...`).
Change a line's wording and `smoke/*.sh` and `e2e/drive*.py` need to hear about it.
"""
import hashlib, io, json, os, re, time, zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, quote, unquote, urlparse

SCOPES = ["me.read", "platforms.read", "roms.read", "firmware.read", "assets.read", "assets.write", "devices.read", "devices.write", "roms.user.write"]
PAIRING_CODE = "12345678"
PROTOCOLS = ("legacy", "snapshots")


def romm_hash(blob):
    """RomM's content hash of a save: a zip is hashed by its entries (names and contents, not the zip's own
    bytes, so the same files zipped twice agree), anything else as the whole file."""
    try:
        z = zipfile.ZipFile(io.BytesIO(blob))
    except zipfile.BadZipFile:
        return hashlib.md5(blob).hexdigest()
    lines = [f"{n}:{hashlib.md5(z.read(n)).hexdigest()}" for n in sorted(z.namelist()) if not n.endswith("/")]
    return hashlib.md5("\n".join(lines).encode()).hexdigest()


def zip_entries(blob):
    """The file names inside a zip, or None when `blob` is not one."""
    try:
        return sorted(n for n in zipfile.ZipFile(io.BytesIO(blob)).namelist() if not n.endswith("/"))
    except zipfile.BadZipFile:
        return None


def multipart_file(body, ctype, field):
    """(file name, bytes) of the part called `field` in a multipart body, or (None, None)."""
    boundary = re.search(r"boundary=(.+)", ctype).group(1).encode()
    for part in body.split(b"--" + boundary):
        if (b'name="' + field.encode() + b'"') in part:
            head, _, data = part.partition(b"\r\n\r\n")
            return re.search(rb'filename="([^"]*)"', head).group(1).decode(), data.rsplit(b"\r\n", 1)[0]
    return None, None


def multipart_field(body, ctype, field):
    """The bytes of the part called `field` in a multipart body (a file or not), or None."""
    boundary = re.search(r"boundary=(.+)", ctype).group(1).encode()
    for part in body.split(b"--" + boundary):
        if (b'name="' + field.encode() + b'"') in part.partition(b"\r\n\r\n")[0]:
            return part.partition(b"\r\n\r\n")[2].rsplit(b"\r\n", 1)[0]
    return None


def stamp(blob):
    """An `updated_at` that changes whenever the bytes do."""
    return f"T{len(blob)}-{hashlib.md5(blob).hexdigest()[:6]}"


def _query(url):
    return {k: v[0] for k, v in parse_qs(url.query).items()}


class FakeRomm(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    token = None
    firmware = {}
    check_content_hash = False
    log = None
    protocol = os.environ.get("FAKE_ROMM_PROTOCOL", "legacy")

    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)
        if cls.protocol not in PROTOCOLS:
            raise ValueError(f"FAKE_ROMM_PROTOCOL={cls.protocol!r}: expected one of {PROTOCOLS}")
        cls.states, cls.saves, cls.seen, cls.next_id = {}, {}, {}, [100]
        cls.channels, cls.snapshots, cls.blobs = {}, {}, {}  # snapshots protocol: channel id -> channel, snapshot id -> snapshot, content hash -> (name, bytes)

    def log_message(self, *args):
        pass

    def note(self, line):
        self.log.write(line + "\n")
        self.log.flush()

    def send(self, code, obj=None, raw=None, ctype=None):
        body = raw if raw is not None else json.dumps(obj if obj is not None else {}).encode()
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", ctype or ("application/octet-stream" if raw is not None else "application/json"))
        self.end_headers()
        self.wfile.write(body)
        return True  # so that a route can `return self.send(...)`, and a `get_extra` hook says it answered

    def authed(self):
        if self.headers.get("Authorization") != f"Bearer {self.token}":
            self.send(401, {"detail": "Not authenticated"})
            return False
        return True

    def body(self):
        return self.rfile.read(int(self.headers.get("Content-Length") or 0))

    def _state_view(self, i):
        v = self.states[i]
        return dict(id=i, rom_id=v["rom_id"], file_name=v["name"], file_size_bytes=len(v["data"]), emulator=v["emulator"], updated_at=v["updated"])

    def heartbeat(self):
        """What `/api/heartbeat` says. A server that does snapshot sync announces it with a SAVE_SYNC section; an older
        one answers all the same, just without it."""
        if self.protocol == "snapshots":
            return {"SYSTEM": {"VERSION": "5.5.1"}, "SAVE_SYNC": {"SNAPSHOT_RETENTION": 10, "SNAPSHOT_BRANCH_LIFETIME_DAYS": 30}}
        return {"SYSTEM": {"VERSION": "4.4.0"}}

    def rom_json(self, rom):
        """A ROM as a harness library lists it. Snapshot sync derives a save's channel from the ROM's game file, so a
        5.5 server has to name the files; the libraries here leave `files` empty, and one is made up from the ROM's own
        file name. (Under the legacy protocol the ROM is passed through untouched, as it always was.)"""
        if self.protocol != "snapshots" or rom.get("files"):
            return rom
        return {**rom, "files": [dict(id=rom["id"] * 10, rom_id=rom["id"], file_name=rom["fs_name"], file_size_bytes=rom.get("fs_size_bytes", 0),
                                      category=None, missing_from_fs=False, is_top_level=True)]}

    def _snapshot_view(self, snap):
        sv = self.saves[snap["save_id"]]
        return dict(id=snap["id"], digest=f"digest-{snap['id']}", channel_id=snap["channel"], is_hardcore=snap["hardcore"], created_at=snap["created"],
                    save=dict(id=snap["save_id"], file_name=sv["name"], file_size_bytes=len(sv["data"]), content_hash=sv["hash"], identity_hash=sv["hash"],
                              shape=snap["shape"], format=snap["format"], download_path=f"/api/saves/{snap['save_id']}/content?timestamp=t&name={quote(sv['name'])}"))

    def _channel_view(self, chan):
        cur = self.snapshots.get(chan["current"])
        return dict(id=chan["id"], label=chan["label"], is_own=True, is_hardcore=bool(cur and cur["hardcore"]), rom_file_id=chan["rom_file_id"],
                    current=self._snapshot_view(cur) if cur else None)

    def get_extra(self, path, query):
        """A harness's own GET routes (library, covers, ...). Send the response and return True, or return falsy."""
        return False

    def post_extra(self, path, query, body):
        """A harness's own POST routes. Send the response and return True, or return falsy."""
        return False

    def do_GET(self):
        u = urlparse(self.path)
        p, q = unquote(u.path), _query(u)
        self.note(f"GET {self.path}")
        if p == "/api/heartbeat":  # public, like the real one
            return self.send(200, self.heartbeat())
        if not self.authed():
            return
        if self.get_extra(p, q):
            return
        if self.protocol == "snapshots":
            if p == "/api/channels":
                wanted = {int(i) for i in parse_qs(u.query).get("rom_file_id", [])}
                return self.send(200, [self._channel_view(c) for c in self.channels.values() if c["rom_file_id"] in wanted])
            m = re.fullmatch(r"/api/snapshots/(\d+)", p)
            if m and int(m.group(1)) in self.snapshots:
                if q.get("hold") == "true":
                    self.note(f"  SNAPSHOT-HOLD id={m.group(1)} device={q.get('device_id')}")
                return self.send(200, self._snapshot_view(self.snapshots[int(m.group(1))]))
        m = re.fullmatch(r"/api/firmware/(\d+)/content/(.+)", p)
        if m and self.firmware.get(int(m.group(1)), (None,))[0] == m.group(2):
            return self.send(200, raw=self.firmware[int(m.group(1))][1])
        if p == "/api/states":
            want = int(q["rom_id"]) if "rom_id" in q else None
            return self.send(200, [dict(self._state_view(i), missing_from_fs=False) for i, v in self.states.items() if want in (None, v["rom_id"])])
        m = re.match(r"/api/states/(\d+)/content", p)
        if m:
            return self.send(200, raw=self.states[int(m.group(1))]["data"])
        m = re.match(r"/api/saves/(\d+)/content", p)
        if m:
            sv = self.saves[int(m.group(1))]
            if q.get("device_id") and q.get("optimistic") != "false":
                self.seen[(q["device_id"], sv["rom_id"], sv["emulator"])] = sv["hash"]
            return self.send(200, raw=sv["data"])
        m = re.fullmatch(r"/api/saves/(\d+)", p)
        if m and int(m.group(1)) in self.saves:
            sv = self.saves[int(m.group(1))]
            return self.send(200, {"id": int(m.group(1)), "rom_id": sv["rom_id"], "file_name": sv["name"], "content_hash": sv["hash"]})
        self.send(404, {"detail": "nope"})

    def do_PUT(self):
        p, data = urlparse(self.path).path, self.body()
        if not self.authed():
            return
        m = re.match(r"/api/states/(\d+)$", p)
        if m:
            i = int(m.group(1))
            _, blob = multipart_file(data, self.headers["Content-Type"], "stateFile")
            v = self.states[i]
            v["data"], v["updated"] = blob, stamp(blob)
            self.note(f"  STATE-UPLOAD {v['name']} emu={v['emulator']} (update via PUT) {blob!r}")
            return self.send(200, self._state_view(i))
        self.send(404, {"detail": "nope"})

    def do_POST(self):
        u = urlparse(self.path)
        p, q, data = u.path, _query(u), self.body()
        self.note(f"POST {self.path}")
        if p == "/api/client-tokens/exchange":
            if json.loads(data)["code"] != PAIRING_CODE:
                return self.send(404, {"detail": "Invalid or expired code"})
            return self.send(200, dict(id=1, raw_token=self.token, scopes=SCOPES, device_id=None))
        if not self.authed():
            return
        if self.post_extra(p, q, data):
            return
        if p == "/api/devices":
            reg = json.loads(data)
            self.note(f"  DEVICE {reg}")
            return self.send(201, dict(device_id="dev-" + hashlib.md5(reg["name"].encode()).hexdigest()[:6], name=reg["name"]))
        if self.protocol == "snapshots":
            if p == "/api/snapshots":
                return self._post_snapshot(q, data)
            if p == "/api/play-sessions":
                sessions = json.loads(data).get("sessions", [])
                self.note(f"  PLAY-SESSIONS device={q.get('device_id') or json.loads(data).get('device_id')} n={len(sessions)} {[(x.get('rom_id'), x.get('duration_ms')) for x in sessions]}")
                return self.send(201, {})
        if p == "/api/states":
            return self._post_state(q, data)
        if p == "/api/saves":
            return self._post_save(q, data)
        m = re.fullmatch(r"/api/saves/(\d+)/downloaded", p)
        if m and int(m.group(1)) in self.saves:
            sv = self.saves[int(m.group(1))]
            self.seen[(json.loads(data)["device_id"], sv["rom_id"], sv["emulator"])] = sv["hash"]
            self.note(f"  SAVE-CONFIRMED id={m.group(1)}")
            return self.send(200, {})
        if p == "/api/sync/negotiate":
            return self._negotiate(json.loads(data))
        if re.match(r"/api/sync/sessions/\d+/complete", p):
            self.note(f"  COMPLETE {data.decode()[:200]}")
            return self.send(200, {})
        self.send(404, {"detail": "nope"})

    def _post_state(self, q, data):
        name, blob = multipart_file(data, self.headers["Content-Type"], "stateFile")
        rom_id = int(q["rom_id"])
        existing = [i for i, v in self.states.items() if v["name"] == name and v["rom_id"] == rom_id]
        if existing:
            i = existing[0]
        else:
            self.next_id[0] += 1
            i = self.next_id[0]
        self.states[i] = dict(rom_id=rom_id, emulator=q.get("emulator"), name=name, data=blob, updated=stamp(blob))
        self.note(f"  STATE-UPLOAD {name} emu={q.get('emulator')} {'(update)' if existing else '(new)'} {blob!r}")
        return self.send(201, self._state_view(i))

    def _post_save(self, q, data):
        name, blob = multipart_file(data, self.headers["Content-Type"], "saveFile")
        digest = romm_hash(blob)
        if self.check_content_hash and q.get("content_hash") not in (None, digest):
            self.note(f"  SAVE-REFUSED content_hash={q.get('content_hash')} but the bytes hash to {digest}")
            return self.send(422, {"detail": "content_hash mismatch"})
        self.next_id[0] += 1
        i = self.next_id[0]
        rom_id = int(q["rom_id"])
        self.saves[i] = dict(rom_id=rom_id, emulator=q.get("emulator"), slot=q.get("slot"), name=name, data=blob, hash=digest)
        if q.get("device_id") and q.get("slot"):
            self.seen[(q["device_id"], rom_id, q.get("emulator"))] = digest
        self.note(f"  SAVE-UPLOAD slot={q.get('slot')} emu={q.get('emulator')} name={name} bytes={len(blob)} hash={digest} entries={zip_entries(blob)}")
        return self.send(201, {"id": i, "rom_id": rom_id, "file_name": name})

    def _new_snapshot(self, chan, man, name, blob, digest, current):
        """Stores a snapshot of `blob` on `chan`; `current` makes it the channel's current one, otherwise it is a branch
        (what the server keeps of a push it refused, so that nothing a device sent is lost)."""
        self.next_id[0] += 1
        save_id = self.next_id[0]
        self.next_id[0] += 1
        snap_id = self.next_id[0]
        self.saves[save_id] = dict(rom_id=None, emulator=man.get("emulator"), slot=None, name=name, data=blob, hash=digest)
        self.snapshots[snap_id] = dict(id=snap_id, channel=chan["id"], save_id=save_id, hardcore=bool(man.get("is_hardcore")), shape=man["save"]["shape"],
                                       format=man["save"]["format"], created=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), branch=not current)
        if current:
            chan["current"] = snap_id
        return self.snapshots[snap_id]

    def _post_snapshot(self, q, data):
        """The 5.5 push: a manifest saying which channel, which snapshot the device last held (`expected_current_id`) and
        what the save hashes to, and the save itself unless the device believes the server already has it."""
        ctype = self.headers["Content-Type"]
        man = json.loads(multipart_field(data, ctype, "manifest"))
        name, blob = multipart_file(data, ctype, "save")
        want, exp, cid = man["save"]["hash"], man.get("expected_current_id"), man["channel_id"]
        if man.get("parent_snapshot_id") is not None and man["parent_snapshot_id"] not in self.snapshots:
            self.note(f"  SNAPSHOT-REFUSED parent {man['parent_snapshot_id']} is unknown")
            return self.send(404, {"detail": "Parent snapshot not found"})
        if blob is None:
            if want not in self.blobs:
                self.note(f"  SNAPSHOT-MISSING the server has no content with hash {want}")
                return self.send(400, {"detail": "missing parts", "missing": ["save"]})
            name, blob = self.blobs[want]
        digest = romm_hash(blob)
        if self.check_content_hash and want != digest:
            self.note(f"  SAVE-REFUSED content_hash={want} but the bytes hash to {digest}")
            return self.send(422, {"detail": "content_hash mismatch"})
        self.blobs[digest] = (name, blob)

        chan = self.channels.setdefault(cid, dict(id=cid, label=man.get("label") or "default", rom_file_id=man["rom_file_id"], current=None))
        cur = self.snapshots.get(chan["current"])
        if cur and cur["id"] != exp:
            branch = self._new_snapshot(chan, man, name, blob, digest, current=False)
            self.note(f"  SNAPSHOT-CONFLICT channel={cid} current={cur['id']} expected={exp} -> kept as branch {branch['id']}")
            return self.send(409, dict(current=self._snapshot_view(cur), branch=self._snapshot_view(branch), reason="the channel has moved on since this device last held it"))
        if cur and cur["hardcore"] and not man.get("is_hardcore") and not man.get("approve_hardcore_downgrade"):
            self.note(f"  SNAPSHOT-HARDCORE-DOWNGRADE channel={cid} current={cur['id']}")
            return self.send(409, dict(hardcore_downgrade=True, current=self._snapshot_view(cur)))
        if cur and self.saves[cur["save_id"]]["hash"] == digest and cur["hardcore"] == bool(man.get("is_hardcore")):
            self.note(f"  SNAPSHOT-NOOP channel={cid} already holds these bytes as snapshot {cur['id']}")
            return self.send(200, self._snapshot_view(cur))
        snap = self._new_snapshot(chan, man, name, blob, digest, current=True)
        self.note(f"  SNAPSHOT-UPLOAD emu={man.get('emulator')} name={name} bytes={len(blob)} hash={digest} entries={zip_entries(blob)} "
                  f"id={snap['id']} channel={cid} expected={exp} hardcore={snap['hardcore']}")
        return self.send(201, self._snapshot_view(snap))

    def _negotiate(self, req):
        """The device-sync decision, per game and emulator, over the newest `autosave` the server holds: what the
        device sent is compared with it and with what that device last saw (`seen`)."""
        ops, dev = [], req["device_id"]
        mine = {(x["rom_id"], x["emulator"], x["slot"]): x for x in req["saves"]}
        for rid in req["rom_ids"]:
            latest = {}
            for i, sv in sorted(self.saves.items()):
                if sv["rom_id"] == rid and sv["slot"] == "autosave" and sv["emulator"] in (req.get("emulators") or [sv["emulator"]]):
                    latest[sv["emulator"]] = (i, sv)
            for emu, (i, sv) in latest.items():
                loc = mine.pop((rid, emu, "autosave"), None)
                base = dict(rom_id=rid, save_id=i, file_name=sv["name"], slot="autosave", emulator=emu)
                last = self.seen.get((dev, rid, emu))
                if loc is None:
                    ops.append({**base, "action": "download"})
                elif loc["content_hash"] == sv["hash"]:
                    ops.append({**base, "action": "no_op"})
                elif last == sv["hash"]:
                    ops.append({**base, "action": "upload", "save_id": None})
                elif loc["content_hash"] == last:
                    ops.append({**base, "action": "download"})
                else:
                    ops.append({**base, "action": "conflict"})
        for (rid, emu, slot), x in mine.items():
            ops.append(dict(action="upload", rom_id=rid, save_id=None, file_name=x["file_name"], slot=slot, emulator=emu))
        self.note(f"  NEGOTIATE -> {[o['action'] for o in ops]}")
        return self.send(200, dict(session_id=5, operations=ops))


def serve(handler, port, log_path, host="127.0.0.1"):
    """Runs `handler` (a `FakeRomm` subclass) until killed, logging to `log_path`."""
    os.makedirs(os.path.dirname(log_path) or ".", exist_ok=True)
    handler.log = open(log_path, "w")
    handler.log.write(f"PROTOCOL {handler.protocol}\n")
    handler.log.flush()
    ThreadingHTTPServer((host, port), handler).serve_forever()
