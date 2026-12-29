"""Loopback smoke test. Run after cargo build from the repository root."""
import datetime
import os
import socket
import subprocess
import tempfile
import time
import urllib.request
from contextlib import contextmanager
from pathlib import Path


def connect(port):
    return socket.create_connection(("127.0.0.1", port), timeout=3)


def command(text):
    with connect(19500) as sock:
        sock.sendall((text + "\n").encode())
        return sock.makefile("rb").readline().decode().strip()


@contextmanager
def server(journal, access=None):
    env = dict(os.environ, SIMX_PORT="19500", SIMX_FIX_PORT="19501",
               SIMX_WEB_PORT="19502", SIMX_AUTO="0", SIMX_JOURNAL=str(journal))
    env.pop("SIMX_ACCESS_FILE", None)
    if access:
        env["SIMX_ACCESS_FILE"] = str(access)
    proc = subprocess.Popen(["target/debug/titan-simulator"], env=env,
                            stdin=subprocess.DEVNULL)
    try:
        for _ in range(100):
            if proc.poll() is not None:
                raise RuntimeError("simulator failed to start")
            try:
                if command("PING") == ("ERR authentication required" if access else "OK PONG"):
                    break
            except OSError:
                time.sleep(0.03)
        else:
            raise TimeoutError("simulator did not start")
        yield
    finally:
        proc.terminate()
        proc.wait(timeout=3)


def send(sock, seq, kind, body):
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H:%M:%S")
    msg = f"35={kind}|49=BROKER|56=SIMX|34={seq}|52={ts}|{body}".replace("|", "\x01")
    frame = f"8=FIX.4.4\x019={len(msg)}\x01{msg}".encode()
    sock.sendall(frame + f"10={sum(frame) % 256:03d}\x01".encode())


def read(sock, kind):
    data = b""
    while data.count(b"\x01") < 2:
        chunk = sock.recv(1)
        assert chunk, "FIX disconnected"
        data += chunk
    size = int(data.split(b"\x01")[1][2:])
    data += sock.recv(size + 7, socket.MSG_WAITALL)
    assert data[-7:] == f"10={sum(data[:-7]) % 256:03d}\x01".encode()
    tags = dict(field.split("=", 1) for field in data.decode().strip("\x01").split("\x01"))
    assert tags["35"] == kind, tags
    return tags


def exercise():
    with connect(19501) as s:
        send(s, 1, "A", "98=0|108=30|141=Y|")
        read(s, "A")
        send(s, 2, "D", "11=101|55=ALP|54=1|38=100|40=2|44=10.00|59=0|")
        assert read(s, "8")["39"] == "0"
        assert "TRADE" in command("NEW 3 3 9 SELL 40 9.90 DAY")
        fill = read(s, "8")
        assert (fill["14"], fill["151"], fill["31"]) == ("40", "60", "10.00")
        send(s, 3, "G", "11=102|41=101|55=ALP|54=1|38=80|40=2|44=9.95|")
        assert read(s, "8")["151"] == "40"
        send(s, 4, "F", "11=103|41=102|55=ALP|54=1|")
        assert read(s, "8")["39"] == "4"
        send(s, 5, "2", "7=3|16=3|")
        duplicate = read(s, "8")
        assert duplicate["43"] == "Y" and duplicate["17"] == fill["17"]
        send(s, 6, "5", "")
        read(s, "5")


with tempfile.TemporaryDirectory() as temp:
    path = Path(temp) / "smoke.journal"
    with server(path):
        exercise()
        assert command("DISCONNECT") == ""
        assert command("PAUSE") == "OK PAUSE"
        with connect(19500) as stream:
            stream.sendall(b"WATCH BET\n")
            lines = stream.makefile("rb")
            assert lines.readline().startswith(b"SNAP BET 0")
            assert "TRADE" in command("BET TICK")
            assert lines.readline().startswith(b"EVENT BET 1")
            assert lines.readline().startswith(b"SNAP BET 1")
        before = command("BET QUOTE")
        base = "http://127.0.0.1:19502"
        for route in ["/", "/?test=1", "/dashboard", "/dashboard/", "/index.html"]:
            with urllib.request.urlopen(base + route, timeout=3) as page:
                assert page.status == 200 and b"BET" in page.read()
        with connect(19502) as web:
            web.sendall(b"HE")
            time.sleep(0.05)
            web.sendall(b"AD /dashboard?test=1 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            response = web.makefile("rb").read()
            assert response.startswith(b"HTTP/1.1 200") and response.endswith(b"\r\n\r\n")
    with server(path):
        with connect(19501) as s:
            send(s, 7, "A", "98=0|108=30|")
            assert read(s, "A")["34"] == "7"
            send(s, 8, "H", "11=103|55=ALP|")
            status = read(s, "8")
            assert (status["39"], status["14"]) == ("4", "40")
            send(s, 9, "2", "7=3|16=3|")
            assert read(s, "8")["32"] == "40"
            send(s, 10, "5", "")
            read(s, "5")
        assert command("BET QUOTE") == before
        assert command("DEPTH") == "OK Buy [] Sell []"
        command("BET AUTO ON")
        command("PLAY")
        time.sleep(1.3)
        assert command("BET QUOTE") != before
        assert command("BET QUOTE").split()[1] != "1"

    rules = Path(temp) / "rules.journal"
    with server(rules):
        assert command("PAUSE") == "OK PAUSE"
        now = int(command("STATUS").split()[1].split("=")[1])
        assert command(f"NEW 7 9 1 BUY 10 10 GTD {now+500}").startswith("OK")
        assert command("NEW 8 9 2 BUY 10 9 GTC").startswith("OK")
        assert command("VENUE KILL 7").startswith("OK")
        assert command(f"NEW 9 9 3 BUY 10 8 GTT {now+500}").startswith("OK")
        assert command("STEP 500").startswith("OK")
    with server(rules):
        assert "EXPIRE 3" in command("ORDER 3")
        assert command("DEPTH") == "OK Buy [10@9.00] Sell []"
        assert command("BET NEW 7 9 1 BUY 1 10 DAY").startswith("ERR")
        assert command("VENUE ENABLE 7").startswith("OK")
        assert command("BET NEW 7 9 1 BUY 1 10 DAY").startswith("OK")

    access = Path(temp) / "local.key"
    access.write_text("test-only-admin-credential ADMIN\ntest-only-account-credential 8 9\n")
    with server(Path(temp) / "access.journal", access):
        assert command("ALP QUOTE").startswith("ERR")
        with connect(19500) as client:
            client.sendall(b"AUTH test-only-account-credential\nCOD ON\nALP KILL ALL\n"
                           b"NEW 8 7 1 BUY 1 10 DAY\nNEW 8 9 2 BUY 1 10 DAY\nDISCONNECT\n")
            response = client.makefile("rb").read().splitlines()
            assert [r.split()[0] for r in response] == [b"OK", b"OK", b"ERR", b"ERR", b"OK"]
        with connect(19500) as admin:
            admin.sendall(b"AUTH test-only-admin-credential\nORDER 2\nDISCONNECT\n")
            assert b"CANCEL 2" in admin.makefile("rb").read()
print("FIX, stream, dashboard, replay, exchange controls and native access passed")
