"""Loopback acceptance test for SIMX and broker market data."""
import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.request
from urllib.error import HTTPError

url = "http://127.0.0.1:19702"
children = []


def start(binary, **extra):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("SIMX_", "MD_"))}
    p = subprocess.Popen(["target/debug/titan-" + binary],
                         env=dict(env, SIMX_FIX_PORT="19701", **extra))
    children.append(p)
    return p


def get(path, status=200):
    try:
        with urllib.request.urlopen(url + path, timeout=3) as r:
            assert r.status == status
            return json.load(r)
    except HTTPError as e:
        assert e.code == status
        return json.load(e)


def wait(path, test, status=200):
    for _ in range(160):
        try:
            row = get(path, status)
            if test(row):
                return row
        except (OSError, AssertionError):
            pass
        time.sleep(0.1)
    raise AssertionError(path)


def command(line):
    with socket.create_connection(("127.0.0.1", 19700), timeout=3) as s:
        s.sendall((line + "\n").encode())
        reply = s.makefile().readline()
        assert reply.startswith("OK"), reply


def event(stream):
    for line in stream:
        if line.startswith(b"data: "):
            return json.loads(line[6:])
    raise AssertionError("stream closed")


with tempfile.TemporaryDirectory() as folder:
    options = dict(SIMX_PORT="19700", SIMX_WEB_PORT="0", SIMX_AUTO="0",
                   SIMX_JOURNAL=folder + "/exchange.journal")
    try:
        sim = start("simulator", **options)
        start("market-data", MD_PORT="19702")
        health = wait("/health", lambda x: x["ready"])
        assert health["snapshots"] == len(get("/symbols")) == 1002
        get("/quote/INVALID", 404)
        command("PAUSE")
        with urllib.request.urlopen(url + "/stream/ALP", timeout=5) as stream:
            assert event(stream)["asks"] == []
            command("ALP NEW 1 1 1 SELL 100 10 DAY")
            assert event(stream)["asks"] == [[1000, 100]]
            command("ALP NEW 2 1 4 BUY 20 10 IOC")
            command("ALP NEW 2 1 2 BUY 20 10 IOC")
            wait("/quote/ALP", lambda q: q["asks"] == [[1000, 60]])
            assert get("/depth/ALP")["last"] == [[1000, 20]]
            assert get("/candles/ALP")["candles"][-1]["volume"] == 40
            command("STEP 60000")
            command("ALP NEW 2 1 3 BUY 10 10 IOC")
            wait("/candles/ALP", lambda c: len(c["candles"]) == 2)
            sim.terminate()
            sim.wait(timeout=3)
            wait("/quote/ALP", lambda q: q["stale"], 503)
            while not event(stream).get("stale"):
                pass
            sim = start("simulator", **options)
            wait("/health", lambda x: x["epoch"] > health["epoch"])
            assert event(stream)["asks"] == [[1000, 50]]
            assert get("/candles/ALP")["candles"][-1]["volume"] == 10
        command("XABPY TICK")
        wait("/depth/XABPY", lambda q: len(q["bids"]) >= 2)
        print("1002 books, streaming, partial fills, candles and recovery passed")
    finally:
        for p in children:
            if p.poll() is None:
                p.terminate()
            p.wait()
