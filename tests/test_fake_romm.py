"""Checks on the fake RomM server itself (`tests/fake_romm.py`), run without the app or the CLI:

    python3 -m unittest discover -s tests -p 'test_*.py'

The smoke and e2e scripts trust this server to behave like RomM. They only reach its common paths (a push that
works, a conflict), so the rest of what it claims to do is pinned down here: what the heartbeat announces, the
5.5 push rules (content the server lacks is asked for, a repeat is a no-op, a moved channel is a conflict kept as a
branch, a hardcore save isn't replaced by a casual one unless approved, an unknown parent is refused), and that
a server speaking the older protocol has none of the 5.5 routes.
"""
import http.client, io, json, os, sys, threading, unittest
from http.server import ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from fake_romm import FakeRomm, romm_hash  # noqa: E402

TOKEN = "rmm_selftest"


class Snapshots(FakeRomm):
    token, protocol = TOKEN, "snapshots"


class Hashing(FakeRomm):
    """Refuses a push whose manifest hash isn't the one the bytes have, as the smoke server does."""
    token, protocol, check_content_hash = TOKEN, "snapshots", True


class Legacy(FakeRomm):
    token, protocol = TOKEN, "legacy"


def multipart(parts):
    """(content type, body) for [(name, filename or None, bytes)]."""
    boundary, body = "----selftest", b""
    for name, filename, data in parts:
        disp = f'form-data; name="{name}"' + (f'; filename="{filename}"' if filename else "")
        body += f"--{boundary}\r\nContent-Disposition: {disp}\r\n\r\n".encode() + data + b"\r\n"
    return f"multipart/form-data; boundary={boundary}", body + f"--{boundary}--\r\n".encode()


class Server:
    def __init__(self, handler):
        handler.log = io.StringIO()
        self.handler = handler
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=lambda: self.httpd.serve_forever(poll_interval=0.02), daemon=True).start()

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()

    def request(self, method, path, body=None, headers=None, auth=True):
        h = dict(headers or {})
        if auth:
            h["Authorization"] = f"Bearer {TOKEN}"
        c = http.client.HTTPConnection("127.0.0.1", self.httpd.server_address[1])
        c.request(method, path, body=body, headers=h)
        r = c.getresponse()
        raw = r.read()
        c.close()
        try:
            return r.status, json.loads(raw)
        except ValueError:
            return r.status, raw

    def push(self, manifest, save=None, device="dev-1"):
        base = dict(rom_file_id=70, channel_id="chan-1", label="default", expected_current_id=None, is_hardcore=False,
                    save=dict(hash=romm_hash(save or b"unused"), shape="SINGLE", format="native"))
        parts = [("manifest", None, json.dumps({**base, **manifest}).encode())]
        if save is not None:
            parts.append(("save", "Game.srm", save))
        ctype, body = multipart(parts)
        return self.request("POST", f"/api/snapshots?device_id={device}", body, {"Content-Type": ctype})


class ServerTest(unittest.TestCase):
    handler = Snapshots

    def setUp(self):
        self.handler.__init_subclass__()  # a clean server: no channels, snapshots or saves from an earlier test
        self.server = Server(self.handler)
        self.addCleanup(self.server.close)

    def log(self):
        return self.handler.log.getvalue()


class Heartbeat(unittest.TestCase):
    def test_a_5_5_server_announces_snapshot_sync_and_an_older_one_does_not(self):
        for handler, announces in ((Snapshots, True), (Legacy, False)):
            server = Server(handler)
            self.addCleanup(server.close)
            status, hb = server.request("GET", "/api/heartbeat", auth=False)
            self.assertEqual(status, 200, "the heartbeat is public, as RomM's is")
            self.assertEqual(isinstance(hb.get("SAVE_SYNC"), dict), announces, handler.__name__)

    def test_an_unknown_protocol_is_refused_rather_than_taken_for_legacy(self):
        with self.assertRaises(ValueError):
            type("Typo", (FakeRomm,), {"protocol": "snapshot"})  # a missing "s" must not quietly mean "legacy"


class OlderServer(ServerTest):
    handler = Legacy

    def test_has_none_of_the_5_5_routes(self):
        self.assertEqual(self.server.request("GET", "/api/channels?rom_file_id=70")[0], 404)
        self.assertEqual(self.server.request("POST", "/api/play-sessions", b"{}", {"Content-Type": "application/json"})[0], 404)

    def test_passes_a_rom_through_untouched(self):
        rom = dict(id=7, fs_name="Melee.iso", files=[])
        self.assertIs(self.server_rom(rom), rom)

    def server_rom(self, rom):
        return self.handler.rom_json(self.handler, rom)


class Snapshot(ServerTest):
    def test_names_the_game_file_of_a_rom_it_lists_without_files(self):
        rom = dict(id=7, fs_name="Melee.iso", fs_size_bytes=11, files=[])
        files = self.handler.rom_json(self.handler, rom)["files"]
        self.assertEqual([(f["id"], f["rom_id"], f["file_name"], f["is_top_level"]) for f in files], [(70, 7, "Melee.iso", True)])
        has = dict(id=7, fs_name="x", files=[{"id": 1}])
        self.assertIs(self.handler.rom_json(self.handler, has), has, "files the library names are kept")

    def test_asks_for_content_it_does_not_have_then_takes_it(self):
        status, body = self.server.push({"save": dict(hash=romm_hash(b"ONE"), shape="SINGLE", format="native")})
        self.assertEqual((status, body["missing"]), (400, ["save"]))
        status, snap = self.server.push({}, save=b"ONE")
        self.assertEqual(status, 201)
        self.assertEqual(snap["save"]["content_hash"], romm_hash(b"ONE"))
        self.assertEqual((snap["channel_id"], snap["is_hardcore"], snap["save"]["shape"], snap["save"]["format"]), ("chan-1", False, "SINGLE", "native"))
        self.assertIn("SNAPSHOT-UPLOAD", self.log())

    def test_lists_the_channel_with_its_current_snapshot_and_serves_the_bytes(self):
        _, snap = self.server.push({}, save=b"ONE")
        self.assertEqual(self.server.request("GET", "/api/channels?rom_file_id=71")[1], [], "only the files asked about")
        status, channels = self.server.request("GET", "/api/channels?rom_file_id=70&rom_file_id=71")
        self.assertEqual((status, [(c["id"], c["label"], c["is_own"], c["rom_file_id"], c["current"]["id"]) for c in channels]), (200, [("chan-1", "default", True, 70, snap["id"])]))
        status, again = self.server.request("GET", f"/api/snapshots/{snap['id']}?device_id=dev-1&hold=true")
        self.assertEqual((status, again["id"]), (200, snap["id"]))
        self.assertIn("SNAPSHOT-HOLD", self.log())
        self.assertEqual(self.server.request("GET", snap["save"]["download_path"]), (200, b"ONE"))

    def test_a_repeat_is_a_no_op_and_the_same_bytes_need_no_second_copy(self):
        _, first = self.server.push({}, save=b"ONE")
        status, again = self.server.push({"expected_current_id": first["id"]}, save=b"ONE")
        self.assertEqual((status, again["id"]), (200, first["id"]))
        known = dict(hash=romm_hash(b"ONE"), shape="SINGLE", format="native")
        status, hard = self.server.push({"expected_current_id": first["id"], "is_hardcore": True, "save": known})  # no save part: the server has these bytes
        self.assertEqual((status, hard["is_hardcore"]), (201, True), "the same bytes as hardcore are a new snapshot")
        self.assertEqual(hard["save"]["content_hash"], first["save"]["content_hash"])

    def test_a_push_built_on_an_old_snapshot_is_a_conflict_kept_as_a_branch(self):
        _, first = self.server.push({}, save=b"ONE")
        _, second = self.server.push({"expected_current_id": first["id"]}, save=b"TWO")
        status, conflict = self.server.push({"expected_current_id": first["id"]}, save=b"MINE")
        self.assertEqual(status, 409)
        self.assertEqual((conflict["current"]["id"], conflict["branch"]["id"] > second["id"]), (second["id"], True))
        self.assertEqual(self.server.request("GET", conflict["branch"]["save"]["download_path"])[1], b"MINE", "nothing a device sent is lost")
        self.assertEqual(self.server.request("GET", "/api/channels?rom_file_id=70")[1][0]["current"]["id"], second["id"], "the branch is not the current save")
        self.assertIn("SNAPSHOT-CONFLICT", self.log())

    def test_a_device_that_holds_nothing_conflicts_with_a_channel_that_has_a_save(self):
        self.server.push({}, save=b"ONE")
        self.assertEqual(self.server.push({"expected_current_id": None}, save=b"MINE")[0], 409)

    def test_a_casual_save_does_not_replace_a_hardcore_one_unless_approved(self):
        _, hard = self.server.push({"is_hardcore": True}, save=b"HARD")
        status, refusal = self.server.push({"expected_current_id": hard["id"]}, save=b"CASUAL")
        self.assertEqual((status, refusal["hardcore_downgrade"], refusal["current"]["id"]), (409, True, hard["id"]))
        status, snap = self.server.push({"expected_current_id": hard["id"], "approve_hardcore_downgrade": True}, save=b"CASUAL")
        self.assertEqual((status, snap["is_hardcore"]), (201, False))

    def test_refuses_a_parent_it_does_not_know(self):
        status, body = self.server.push({"parent_snapshot_id": 999}, save=b"ONE")
        self.assertEqual((status, body["detail"]), (404, "Parent snapshot not found"))

    def test_takes_play_sessions(self):
        status, _ = self.server.request("POST", "/api/play-sessions", json.dumps({"device_id": "dev-1", "sessions": [{"rom_id": 7, "duration_ms": 1234}]}).encode(),
                                        {"Content-Type": "application/json"})
        self.assertEqual(status, 201)
        self.assertIn("PLAY-SESSIONS device=dev-1 n=1 [(7, 1234)]", self.log())

    def test_wants_the_token(self):
        self.assertEqual(self.server.request("GET", "/api/channels?rom_file_id=70", auth=False)[0], 401)


class HashChecking(ServerTest):
    handler = Hashing

    def test_refuses_a_hash_that_is_not_the_bytes(self):
        status, _ = self.server.push({"save": dict(hash="0" * 32, shape="SINGLE", format="native")}, save=b"ONE")
        self.assertEqual(status, 422)
        self.assertIn("SAVE-REFUSED", self.log())
        self.assertEqual(self.server.push({}, save=b"ONE")[0], 201)


if __name__ == "__main__":
    unittest.main()
