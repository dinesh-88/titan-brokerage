"""Loopback OMS and pre-trade risk acceptance test. Build workspace first."""
import os
import queue
import socket
import subprocess
import tempfile
import threading
import time
from pathlib import Path


def launch(name, **args):
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("SIMX_", "OMS_", "BROKER_"))}
    proc = subprocess.Popen(["target/debug/titan-" + name], text=True,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            env=dict(env, SIMX_FIX_PORT="19811", **args))
    children.append(proc)
    proc.lines = queue.Queue()

    def collect():
        for line in proc.stdout:
            proc.lines.put(line)

    threading.Thread(target=collect, daemon=True).start()
    return proc


def expect(proc, text):
    end = time.monotonic() + 5
    lines = []
    while time.monotonic() < end:
        try:
            row = proc.lines.get(timeout=0.1)
            lines.append(row)
            if text in row:
                return
        except queue.Empty:
            if proc.poll() is not None:
                break
    raise AssertionError((text, lines))


def request(line, result):
    print(line, file=oms.stdin, flush=True)
    expect(oms, result)


def exchange(line):
    with socket.create_connection(("127.0.0.1", 19810), timeout=3) as sock:
        sock.sendall((line + "\n").encode())
        reply = sock.makefile().readline()
        assert reply.startswith("OK"), reply


children = []
with tempfile.TemporaryDirectory() as folder:
    try:
        sim = launch("simulator", SIMX_AUTO="0", SIMX_PORT="19810", SIMX_WEB_PORT="0",
                     SIMX_JOURNAL=folder + "/exchange.journal")
        expect(sim, "listening")
        settings = dict(OMS_CASH_CENTS="100000", BROKER_DATA=folder)
        oms = launch("oms", **settings)
        expect(oms, "READY")
        request("NEW 10 ALP SELL 1 10 DAY", "REJECT insufficient shares")
        request("NEW 11 ALP BUY 1001 1 DAY", "REJECT quantity limit")
        request("NEW 12 ALP BUY 1000 26 DAY", "REJECT notional limit")
        request("NEW 1 ALP BUY 100 10 DAY", "39=0|")
        request("NEW 1 ALP BUY 1 10 DAY", "REJECT invalid or duplicate ID")
        request("NEW 13 ALP BUY 1 10 DAY", "REJECT insufficient cash")
        exchange("ALP NEW 2 1 100 SELL 20 10 IOC")
        expect(oms, "39=1|")
        request("ACCOUNT", "cash=80000 held=80000 available=0")
        request("REPLACE 2 1 ALP BUY 100 11 DAY", "REJECT insufficient cash")
        request("REPLACE 2 1 ALP BUY 80 9 DAY", "150=5|")
        request("ACCOUNT", "cash=80000 held=54000 available=26000")
        request("REPLACE 3 2 ALP BUY 80 0.50 DAY", "35=9|")
        request("ACCOUNT", "cash=80000 held=54000 available=26000")
        request("CANCEL 4 2 ALP BUY", "39=4|")
        request("NEW 5 ALP SELL 20 11 DAY", "39=0|")
        request("POSITION ALP", "shares=20 held=20 available=0")
        request("NEW 14 ALP SELL 1 11 DAY", "REJECT insufficient shares")
        request("QUIT", "35=5|")
        assert oms.wait(timeout=3) == 0
        exchange("ALP NEW 2 1 101 BUY 20 11 IOC")
        oms = launch("oms", **settings)
        expect(oms, "39=2|")
        request("ACCOUNT", "cash=102000 held=0 available=102000")
        request("ORDERS", "id=5 ALP SELL qty=20 price=1100 filled=20 state=FILLED")
        request("NEW 6 BAD BUY 1 10 DAY", "39=8|")
        request("ACCOUNT", "cash=102000 held=0 available=102000")
        request("QUIT", "35=5|")
        assert oms.wait(timeout=3) == 0
        journal = Path(folder, "19811-BROKER.journal").read_text()
        assert journal.count(" OUT D|") == 3
        print("OMS holds, limits, rejects, partial fills, changes and offline fills passed")
    finally:
        for p in children:
            if p.poll() is None:
                p.kill()
            p.wait()

# Two firms deliberately share local account IDs and client names.
children = []
with tempfile.TemporaryDirectory() as folder:
    try:
        sim = launch("simulator", SIMX_AUTO="0", SIMX_PORT="19810", SIMX_WEB_PORT="0",
                     SIMX_FIX_CONFIG="exchange/config/sessions.txt")
        expect(sim, "listening")
        settings = dict(OMS_CASH_CENTS="100000", BROKER_DATA=folder,
                        BROKER_STRUCTURE="brokerage/config/structure.txt")
        alpha = oms = launch("oms", BROKER_ID="ALPHA", **settings)
        expect(oms, "READY")
        request("STRUCTURE", "tenant=11 company=Alpha Securities")
        request("NEW 1 ALP BUY 100 10 DAY", "39=0|")
        request("ACCOUNT", "available=0 ")
        oms = launch("oms", BROKER_ID="BRAVO", **settings)
        expect(oms, "READY")
        request("STRUCTURE", "tenant=22 company=Bravo Securities")
        request("ACCOUNT", "available=100000 ")
        request("ORDERS", "ORDERS 0")
        request("CANCEL 2 1 ALP BUY", "REJECT unknown order")
        request("QUIT", "35=5|")
        oms = alpha
        request("CANCEL 2 1 ALP BUY", "39=4|")
        request("QUIT", "35=5|")
        assert oms.wait(timeout=3) == 0
        changed = Path(folder, "changed.txt")
        changed.write_text(Path(settings["BROKER_STRUCTURE"]).read_text().replace(
            "ALPHA Cash", "TEMP Cash").replace("BRAVO Cash", "ALPHA Cash"))
        settings["BROKER_STRUCTURE"] = str(changed)
        assert launch("oms", BROKER_ID="ALPHA", **settings).wait(timeout=3) != 0
        print("Broker structure, separate balances, cancellation scope and journal binding passed")
    finally:
        for p in children:
            if p.poll() is None:
                p.kill()
            p.wait()
