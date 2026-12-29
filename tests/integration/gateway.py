"""Loopback acceptance test for the native broker initiator and SIMX."""
import os
import queue
import subprocess
import tempfile
import threading
import time
from pathlib import Path


def start(binary, **options):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("SIMX_", "BROKER_"))}
    proc = subprocess.Popen(["target/debug/titan-" + binary], text=True,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            env=dict(env, SIMX_FIX_PORT="19601", **options))
    children.append(proc)
    proc.lines = queue.Queue()
    threading.Thread(target=lambda: [proc.lines.put(line) for line in proc.stdout],
                     daemon=True).start()
    return proc


def expect(proc, *terms):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        try:
            row = proc.lines.get(timeout=0.2)
        except queue.Empty:
            assert proc.poll() is None, terms
            continue
        if all(term in row for term in terms):
            return row
    raise AssertionError(terms)


def send(p, line):
    print(line, file=p.stdin, flush=True)


def venue():
    p = start("simulator", SIMX_PORT="19600", SIMX_AUTO="0", SIMX_WEB_PORT="0",
              SIMX_FIX_CONFIG=str(root / "sessions.key"),
              SIMX_JOURNAL=str(root / "venue.journal"))
    expect(p, "listening")
    return p


def gateway(name):
    p = start("gateway", BROKER_DATA=str(root), BROKER_ID=name, BROKER_PASSWORD="test-session-key-123",
              BROKER_COPY="1" if name.endswith("_COPY") else "0")
    expect(p, "READY")
    return p


def logout(p):
    send(p, "QUIT")
    expect(p, "35=5|")
    assert p.wait(timeout=3) == 0


children = []
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root / "sessions.key").write_text(
        "ALPHA TRADE 11 1 test-session-key-123\n"
        "BRAVO TRADE 22 1 test-session-key-123\n"
        "ALPHA_COPY COPY ALPHA test-session-key-123\n")
    try:
        sim = venue()
        a, b, copy = map(gateway, ("ALPHA", "BRAVO", "ALPHA_COPY"))
        send(b, "WATCH ALP")
        expect(b, "35=W|", "55=ALP")
        send(a, "NEW 1 ALP SELL 100 10 DAY")
        expect(a, "35=8|", "39=0|")
        expect(copy, "35=8|", "11=1|")
        expect(b, "35=X|", "271=100")
        send(b, "NEW 1 ALP BUY 20 10 IOC")
        expect(b, "35=8|", "39=2|")
        expect(a, "39=1|", "14=20|")
        expect(copy, "39=1|", "14=20|")
        send(a, "REPLACE 2 1 ALP SELL 80 11 DAY")
        expect(a, "11=2|", "151=60|")
        sim.terminate()
        sim.wait(timeout=3)
        sim = venue()
        for p in (a, b, copy):
            expect(p, "READY")
        expect(b, "35=W|", "271=60")
        send(a, "CANCEL 3 2 ALP SELL")
        expect(a, "11=3|", "39=4|")
        expect(copy, "11=3|", "39=4|")
        logout(a)
        # Roll back the receive cursor across cancellation and logout.
        path = root / "19601-ALPHA.journal"
        rows = path.read_text().splitlines()
        assert "IN 35=5|" in rows[-1]
        tx = rows[-1].split()[0]
        rx = next(line.split()[1] for line in reversed(rows) if " OUT F|" in line)
        rows[-2] = f"{tx} {rx} simulated checkpoint"
        path.write_text("\n".join(rows[:-1]) + "\n")
        a = gateway("ALPHA")
        assert "IN 35=4|" in path.read_text()
        assert any("43=Y|" in row and "39=4|" in row for row in path.read_text().splitlines())
        send(a, "STATUS 3 ALP")
        expect(a, "150=I|", "39=4|")
        time.sleep(11)
        expect(a, "35=0|")
        for p in (a, b, copy):
            logout(p)
        assert "OUT 0" in path.read_text()
        assert all("test-session-key-123" not in file.read_text()
                   for file in root.glob("*.journal"))
        print("Gateway matching, drop copy, reconnect, subscriptions and gap fill passed")
    finally:
        for p in children:
            if p.poll() is None:
                p.kill()
            p.wait()
