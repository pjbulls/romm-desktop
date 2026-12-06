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

The log is a contract, not just a debugging aid: the harness scripts grep it for what the server was sent
(`SAVE-UPLOAD slot=autosave`, `STATE-UPLOAD <name> emu=<id>`, `DEVICE`, `NEGOTIATE`, `COMPLETE`, `GET /api/...`).
Change a line's wording and `smoke/*.sh` and `e2e/drive*.py` need to hear about it.
"""
import hashlib, io, json, os, re, zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlparse

# What a token paired for this app has: the same list as REQUIRED_SCOPES in romm-core (a test there keeps them equal).
SCOPES = ["me.read", "platforms.read", "roms.read", "firmware.read", "assets.read", "assets.write", "devices.read", "devices.write", "roms.user.write"]
PAIRING_CODE = "12345678"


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


def stamp(blob):
    """An `updated_at` that changes whenever the bytes do."""
    return f"T{len(blob)}-{hashlib.md5(blob).hexdigest()[:6]}"


def _query(url):
    return {k: v[0] for k, v in parse_qs(url.query).items()}


class FakeRomm(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    #: What the server accepts as `Authorization: Bearer <token>`, and hands out for the pairing code. Required.
    token = None
    #: `{firmware id: (file name, bytes)}` served from `/api/firmware/<id>/content/<name>`.
    firmware = {}
    #: Refuse (422) a save upload whose `content_hash` is not the hash of the bytes sent. Off by default: the
    #: app's own hash is only checked where a harness asks for it.
    check_content_hash = False
    #: Open log file; `serve` sets it.
    log = None

    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)
        # Each server has its own world: saves and states by id, the hash each device last saw of each save,
        # and the next id to hand out (one counter for both, as before).
        cls.states, cls.saves, cls.seen, cls.next_id = {}, {}, {}, [100]

    # ---- plumbing ---------------------------------------------------------------------------------------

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

    # ---- what a harness adds ----------------------------------------------------------------------------

    def get_extra(self, path, query):
        """A harness's own GET routes (library, covers, ...). Send the response and return True, or return falsy."""
        return False

    def post_extra(self, path, query, body):
        """A harness's own POST routes. Send the response and return True, or return falsy."""
        return False

    # ---- GET --------------------------------------------------------------------------------------------

    def do_GET(self):
        u = urlparse(self.path)
        p, q = unquote(u.path), _query(u)
        self.note(f"GET {self.path}")
        if not self.authed():
            return
        if self.get_extra(p, q):
            return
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
            if q.get("device_id"):
                self.seen[(q["device_id"], sv["rom_id"], sv["emulator"])] = sv["hash"]
            return self.send(200, raw=sv["data"])
        self.send(404, {"detail": "nope"})

    # ---- PUT --------------------------------------------------------------------------------------------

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

    # ---- POST -------------------------------------------------------------------------------------------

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
        if p == "/api/states":
            return self._post_state(q, data)
        if p == "/api/saves":
            return self._post_save(q, data)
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
    ThreadingHTTPServer((host, port), handler).serve_forever()
