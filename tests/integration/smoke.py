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
def server(journal, access=None, sessions=None, auto="0"):
    env = dict(os.environ, SIMX_PORT="19500", SIMX_FIX_PORT="19501",
               SIMX_WEB_PORT="19502", SIMX_AUTO=auto, SIMX_JOURNAL=str(journal))
    env.pop("SIMX_CONFIG", None)
    env.pop("SIMX_ACCESS_FILE", None)
    env.pop("SIMX_FIX_CONFIG", None)
    if sessions:
        env["SIMX_FIX_CONFIG"] = str(sessions)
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


def send(sock, seq, kind, body, sender="BROKER"):
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H:%M:%S")
    msg = f"35={kind}|49={sender}|56=SIMX|34={seq}|52={ts}|{body}".replace("|", "\x01")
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


def login(name, seq=1, key=""):
    sock = connect(19501)
    auth = f"554={key}|" if key else ""
    send(sock, seq, "A", "98=0|108=30|" + auth, name)
    assert read(sock, "A")["56"] == name
    return sock


def multi_session(folder):
    config = folder / "sessions.key"
    secret = "local-testing-only-bravo"
    config.write_text(f"ALPHA TRADE 11 1 -\nBRAVO TRADE 22 1 {secret}\nAUDIT COPY ALPHA -\n")
    journal = folder / "sessions.journal"
    with server(journal, sessions=config):
        with connect(19501) as denied:
            send(denied, 1, "A", "98=0|108=30|554=wrong|", "BRAVO")
            assert denied.recv(1) == b""
        with login("ALPHA") as a, login("BRAVO", key=secret) as b, login("AUDIT") as copy:
            with connect(19501) as duplicate:
                send(duplicate, 1, "A", "98=0|108=30|", "ALPHA")
                assert duplicate.recv(1) == b""
            sell = "11=5|55=ALP|54=2|38=100|40=2|44=10|59=0|"
            buy = "11=5|55=ALP|54=1|38=40|40=2|44=10|59=0|"
            send(copy, 2, "D", sell, "AUDIT")
            assert read(copy, "8")["39"] == "8"
            send(a, 2, "D", sell, "ALPHA")
            maker = read(a, "8")
            assert read(copy, "8")["17"] == maker["17"]
            send(b, 2, "F", "11=6|41=5|55=ALP|54=2|", "BRAVO")
            assert read(b, "9")["37"] == "NONE"
            md = "262=prices|263=1|264=5|265=1|267=2|269=0|269=1|146=1|55=ALP|"
            send(b, 3, "V", md, "BRAVO")
            assert read(b, "W")["271"] == "100"
            send(b, 4, "D", buy, "BRAVO")
            taker = read(b, "8")
            assert taker["37"] != maker["37"]
            assert read(b, "8")["39"] == "2"
            change = read(b, "X")
            assert change["279"] == "1" and change["271"] == "60"
            part = read(a, "8")
            assert part["39"] == "1" and read(copy, "8")["17"] == part["17"]
            send(b, 5, "V", "262=prices|263=2|", "BRAVO")
            send(b, 6, "1", "112=unsubscribed|", "BRAVO")
            assert read(b, "0")["112"] == "unsubscribed"
            send(a, 3, "5", "", "ALPHA")
            read(a, "5")
            assert "TRADE" in command("NEW 33 1 11 BUY 60 10 DAY")
            final = read(copy, "8")
            assert final["39"] == "2" and final["37"] == maker["37"]
            send(copy, 3, "5", "", "AUDIT")
            read(copy, "5")
    assert secret.encode() not in journal.read_bytes()
    with server(journal, sessions=config):
        with login("ALPHA", 4) as a, login("AUDIT", 4) as copy:
            assert read(a, "8")["17"] == final["17"]
            send(copy, 5, "1", "112=cursor|", "AUDIT")
            assert read(copy, "0")["112"] == "cursor"
            send(a, 5, "H", "11=5|55=ALP|", "ALPHA")
            assert read(a, "8")["14"] == "100"
            assert command("ALP DEPTH") == "OK Buy [] Sell []"


with tempfile.TemporaryDirectory() as temp:
    multi_session(Path(temp))
print("Independent FIX sessions, duplicate client IDs, offline drop copy and market data passed")


def session_day(folder):
    journal = folder / "test-day.journal"
    with server(journal):
        assert command("PAUSE") == "OK PAUSE"
        at = int(command("STATUS").split()[1].split("=")[1])
        with login("BROKER") as trader:
            assert "BROKER TRADE 1 1 ONLINE" in command("SESSIONS")
            send(trader, 2, "D", "11=1|55=ALP|54=1|38=10|40=4|99=11|44=12|")
            assert read(trader, "8")["150"] == "0"
            send(trader, 3, "G", "11=2|41=1|55=ALP|54=1|38=8|40=4|99=10|44=11|")
            assert read(trader, "8")["38"] == "8"
            assert "REST" in command("NEW 3 3 20 SELL 10 10 DAY")
            assert "TRIGGER" in command("NEW 4 4 21 BUY 2 10 DAY")
            assert read(trader, "8")["14"] == "8"
            send(trader, 4, "D", f"11=3|55=ALP|54=1|38=10|40=2|44=9|59=6|9004={at+10}|")
            assert read(trader, "8")["150"] == "0"
            assert command("STEP 10").startswith("OK")
            assert read(trader, "8")["39"] == "C"
            for when, action in [(100, "AUCTION CLOSE"), (200, "UNCROSS"),
                                 (300, "CLOSE"), (500, "OPEN")]:
                assert command(f"AT {at+when} ALP {action}").startswith("OK SCHEDULED")
            command("STEP 90")
            send(trader, 5, "D", "11=4|55=ALP|54=1|38=10|40=2|44=10|59=7|")
            assert read(trader, "8")["150"] == "0"
            command("STEP 200")
            assert read(trader, "8")["39"] == "C"
            assert "CLOSED" in command("QUOTE")
    with server(journal):
        assert "CLOSED" in command("QUOTE")
        assert "ALP OPEN" in command("SCHEDULE")
        command("STEP 200")
        assert "OPEN" in command("QUOTE")
        assert command("SCHEDULELOG").count(" OK") == 4
    before = journal.read_bytes()
    csv = subprocess.check_output(["target/debug/titan-simulator", "export", str(journal)], text=True)
    assert journal.read_bytes() == before
    assert len(csv.splitlines()) == 3 and ",8,10.00" in csv


with tempfile.TemporaryDirectory() as temp:
    session_day(Path(temp))
print("FIX stops, GTD, closing auction, scheduled recovery and trade export passed")


def disconnect_test(folder):
    access = folder / "participants.key"
    access.write_text("test-only-admin-credential ADMIN\n")
    config = folder / "protected.key"
    config.write_text("PRIMARY TRADE 10 5 local-session-password\n")
    path = folder / "protected.journal"
    with server(path, access=access, sessions=config):
        with connect(19501) as s:
            send(s, 1, "A", "98=0|108=30|554=local-session-password|9005=Y|", "PRIMARY")
            read(s, "A")
            send(s, 2, "D", "11=1|55=ALP|54=2|38=10|40=2|44=10|59=1|", "PRIMARY")
            assert read(s, "8")["39"] == "0"
            s.shutdown(socket.SHUT_WR)
            assert s.recv(1) == b""
        with login("PRIMARY", 3, "local-session-password") as s:
            assert read(s, "8")["39"] == "4"


with tempfile.TemporaryDirectory() as temp:
    disconnect_test(Path(temp))
print("Combined local authentication and FIX disconnect cancellation passed")

with tempfile.TemporaryDirectory() as temp:
    path = Path(temp) / "feed.journal"
    with server(path, auto="1"):
        assert command("PAUSE") == "OK PAUSE"
        symbols = command("STATUS").split("symbols=")[1].split(",")
        assert len(set(symbols)) == len(symbols) == 1002
        with login("BROKER") as feed:
            for seq, symbol in enumerate(symbols, 2):
                send(feed, seq, "V", f"262={symbol}|263=1|264=1|265=0|146=1|55={symbol}|")
                assert read(feed, "W")["55"] == symbol
            assert command("PLAY") == "OK PLAY"
            updates = [read(feed, "W") for _ in symbols]
            assert {m["55"] for m in updates} == set(symbols)
            assert all(int(m["268"]) > 0 for m in updates)
            command("PAUSE")
        quote = command(symbols[-1] + " QUOTE")
        with urllib.request.urlopen("http://127.0.0.1:19502/?symbol=" + symbols[-1]) as page:
            assert page.read().count(b"<article>") == 1
    with server(path, auto="1"):
        assert command(symbols[-1] + " QUOTE") == quote
print("All 1002 FIX subscriptions received automatic updates and replay passed")
