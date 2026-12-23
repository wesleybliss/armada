#!/usr/bin/env python3
"""Live cross-platform Rust <-> Kotlin Armada interop test suite."""

import hashlib
import json
import os
import queue
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUST_CLI = ROOT / "linux" / "target" / "debug" / "armada-cli"
KOTLIN_CLI = ROOT / "android" / "cli" / "build" / "install" / "cli" / "bin" / "cli"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


class CliProc:
    def __init__(self, binary: Path, args: list[str], label: str):
        self.label = label
        self.events: list[dict] = []
        self.stderr_lines: list[str] = []
        self._q: queue.Queue[dict] = queue.Queue()
        self._lock = threading.Lock()
        self.proc = subprocess.Popen(
            [str(binary), *args],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
            start_new_session=True,
        )
        threading.Thread(target=self._read_stdout, daemon=True).start()
        threading.Thread(target=self._read_stderr, daemon=True).start()

    def _read_stdout(self) -> None:
        assert self.proc.stdout is not None
        for raw in self.proc.stdout:
            line = raw.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                self.stderr_lines.append(f"[non-json stdout] {line}")
                continue
            with self._lock:
                self.events.append(obj)
            self._q.put(obj)

    def _read_stderr(self) -> None:
        assert self.proc.stderr is not None
        for raw in self.proc.stderr:
            self.stderr_lines.append(raw.rstrip())

    def wait_for(self, pred, timeout: float = 10.0, start_idx: int = 0) -> tuple[dict, int]:
        deadline = time.monotonic() + timeout
        idx = start_idx
        while True:
            with self._lock:
                while idx < len(self.events):
                    ev = self.events[idx]
                    idx += 1
                    if pred(ev):
                        return ev, idx
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                recent = self.events[-20:]
                errs = self.stderr_lines[-20:]
                raise TimeoutError(
                    f"[{self.label}] timed out waiting for event.\n"
                    f"Recent events: {json.dumps(recent, indent=2)}\n"
                    f"Recent stderr: {errs}"
                )
            try:
                self._q.get(timeout=min(remaining, 0.2))
            except queue.Empty:
                pass

    def mark(self) -> int:
        with self._lock:
            return len(self.events)

    def cmd(self, line: str, cmd_name: str | None = None, timeout: float = 10.0) -> dict:
        assert self.proc.stdin is not None
        start = self.mark()
        verb = cmd_name or line.split()[0]
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()
        ev, _ = self.wait_for(
            lambda e: e.get("event") == "command_result" and e.get("cmd") == verb,
            timeout=timeout,
            start_idx=start,
        )
        return ev

    def stop(self) -> None:
        if self.proc.poll() is not None:
            return
        try:
            assert self.proc.stdin is not None
            self.proc.stdin.write("quit\n")
            self.proc.stdin.flush()
            self.proc.wait(timeout=3)
        except Exception:
            self.kill()

    def kill(self) -> None:
        if self.proc.poll() is None:
            try:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGKILL)
            except ProcessLookupError:
                pass
            try:
                self.proc.wait(timeout=3)
            except Exception:
                pass
        for stream in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            if stream is not None:
                try:
                    stream.close()
                except Exception:
                    pass

    def pause(self) -> None:
        os.killpg(os.getpgid(self.proc.pid), signal.SIGSTOP)

    def resume(self) -> None:
        os.killpg(os.getpgid(self.proc.pid), signal.SIGCONT)


class ArmadaInteropTests(unittest.TestCase):
    def setUp(self) -> None:
        self.assertTrue(RUST_CLI.exists(), f"Missing Rust CLI binary: {RUST_CLI}")
        self.assertTrue(KOTLIN_CLI.exists(), f"Missing Kotlin CLI script: {KOTLIN_CLI}")
        self.tmp = Path(tempfile.mkdtemp(prefix="armada_interop_"))
        self.procs: list[CliProc] = []

    def tearDown(self) -> None:
        for p in self.procs:
            try:
                p.resume()
            except Exception:
                pass
            p.kill()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def spawn_rust(
        self,
        name: str,
        data_dir: Path,
        dl_dir: Path,
        extra: list[str] | None = None,
        enable_tailscale: bool = False,
    ) -> tuple[CliProc, dict]:
        args = [
            "--name", name,
            "--data-dir", str(data_dir),
            "--download-dir", str(dl_dir),
            "--heartbeat-ms", "500",
            "--backoff-ms", "200",
            "--no-mdns",
            "--json",
        ]
        if not enable_tailscale:
            args.append("--no-tailscale")
        if extra:
            args.extend(extra)
        p = CliProc(RUST_CLI, args, f"rust:{name}")
        self.procs.append(p)
        started, _ = p.wait_for(lambda e: e.get("event") == "started", timeout=10.0)
        return p, started

    def spawn_kotlin(
        self,
        name: str,
        data_dir: Path,
        dl_dir: Path,
        extra: list[str] | None = None,
        enable_tailscale: bool = False,
    ) -> tuple[CliProc, dict]:
        args = [
            "--name", name,
            "--data-dir", str(data_dir),
            "--download-dir", str(dl_dir),
            "--heartbeat-ms", "500",
            "--backoff-ms", "200",
            "--no-mdns",
            "--json",
        ]
        if not enable_tailscale:
            args.append("--no-tailscale")
        if extra:
            args.extend(extra)
        p = CliProc(KOTLIN_CLI, args, f"kotlin:{name}")
        self.procs.append(p)
        started, _ = p.wait_for(lambda e: e.get("event") == "started", timeout=15.0)
        return p, started

    def pair_nodes(self, rust: CliProc, r_info: dict, kotlin: CliProc, k_info: dict) -> None:
        r_mark = rust.mark()
        k_mark = kotlin.mark()
        res = rust.cmd(f"pair 127.0.0.1:{k_info['tcp_port']}")
        self.assertTrue(res["ok"], f"pair cmd failed: {res}")
        sas_rust = res["data"]["verification_code"]

        req, _ = kotlin.wait_for(
            lambda e: e.get("event") == "pairing_requested" and e.get("device_id") == r_info["device_id"],
            start_idx=k_mark,
        )
        self.assertEqual(req["verification_code"], sas_rust)

        app = kotlin.cmd(f"approve {r_info['device_id']}")
        self.assertTrue(app["ok"], f"approve failed: {app}")

        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_authenticated",
            start_idx=r_mark,
        )
        kotlin.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == r_info["device_id"]
            and e.get("state") == "connected_authenticated",
            start_idx=k_mark,
        )

    def test_01_udp_discovery_resolution(self) -> None:
        rust, r_info = self.spawn_rust(
            "fedora-r", self.tmp / "r_data", self.tmp / "r_dl",
            ["--port", "0", "--udp-port", "0"],
        )
        r_udp = r_info["udp_port"]
        self.assertIsNotNone(r_udp)

        kotlin, k_info = self.spawn_kotlin(
            "pixel-k", self.tmp / "k_data", self.tmp / "k_dl",
            ["--port", "0", "--udp-port", "0", "--udp-target", f"127.0.0.1:{r_udp}"],
        )

        ev_r, _ = rust.wait_for(
            lambda e: e.get("event") == "discovered" and e.get("device_id") == k_info["device_id"]
        )
        self.assertEqual(ev_r["device_type"], "android")
        self.assertEqual(ev_r["device_name"], "pixel-k")
        self.assertTrue(ev_r["addr"].endswith(f":{k_info['tcp_port']}"))

        ev_k, _ = kotlin.wait_for(
            lambda e: e.get("event") == "discovered" and e.get("device_id") == r_info["device_id"]
        )
        self.assertEqual(ev_k["device_type"], "linux")
        self.assertEqual(ev_k["device_name"], "fedora-r")
        self.assertTrue(ev_k["addr"].endswith(f":{r_info['tcp_port']}"))

    def test_02_mtls_sas_pairing_and_auth_gate(self) -> None:
        rust, r_info = self.spawn_rust(
            "fedora-r", self.tmp / "r_data", self.tmp / "r_dl",
            ["--port", "0", "--no-udp"],
        )
        kotlin, k_info = self.spawn_kotlin(
            "pixel-k", self.tmp / "k_data", self.tmp / "k_dl",
            ["--port", "0", "--no-udp"],
        )

        conn = rust.cmd(f"connect 127.0.0.1:{k_info['tcp_port']}")
        self.assertTrue(conn["ok"], conn)

        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_unpaired"
        )
        kotlin.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == r_info["device_id"]
            and e.get("state") == "connected_unpaired"
        )

        # Auth gate: cannot send files or messages before pairing
        sample = self.tmp / "unpaired.txt"
        sample.write_text("blocked")
        denied = rust.cmd(f"send {k_info['device_id']} {sample}")
        self.assertFalse(denied["ok"])
        denied_msg = rust.cmd(f'send-message {k_info["device_id"]} "blocked"')
        self.assertFalse(denied_msg["ok"])

        self.pair_nodes(rust, r_info, kotlin, k_info)

    def test_03_persistence_and_remembered_address_reconnect_no_discovery(self) -> None:
        r_data, r_dl = self.tmp / "r_data", self.tmp / "r_dl"
        k_data, k_dl = self.tmp / "k_data", self.tmp / "k_dl"

        rust, r_info = self.spawn_rust("fedora-r", r_data, r_dl, ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", k_data, k_dl, ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        k_port = k_info["tcp_port"]
        r_mark = rust.mark()
        kotlin.kill()

        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "reconnecting",
            start_idx=r_mark,
        )

        r_mark2 = rust.mark()
        kotlin2, k_info2 = self.spawn_kotlin(
            "pixel-k", k_data, k_dl, ["--port", str(k_port), "--no-udp"]
        )
        self.assertEqual(k_info2["device_id"], k_info["device_id"])

        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_authenticated",
            timeout=10.0,
            start_idx=r_mark2,
        )
        kotlin2.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == r_info["device_id"]
            and e.get("state") == "connected_authenticated",
            timeout=10.0,
        )

    def test_04_port_change_rediscovery_reconnect(self) -> None:
        r_data, r_dl = self.tmp / "r_data", self.tmp / "r_dl"
        k_data, k_dl = self.tmp / "k_data", self.tmp / "k_dl"

        rust, r_info = self.spawn_rust("fedora-r", r_data, r_dl, ["--port", "0", "--udp-port", "0"])
        r_udp = r_info["udp_port"]
        kotlin, k_info = self.spawn_kotlin(
            "pixel-k", k_data, k_dl,
            ["--port", "0", "--udp-port", "0", "--udp-target", f"127.0.0.1:{r_udp}"],
        )
        self.pair_nodes(rust, r_info, kotlin, k_info)

        r_mark = rust.mark()
        kotlin.kill()
        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "reconnecting",
            start_idx=r_mark,
        )

        r_mark2 = rust.mark()
        kotlin2, k_info2 = self.spawn_kotlin(
            "pixel-k", k_data, k_dl,
            ["--port", "0", "--udp-port", "0", "--udp-target", f"127.0.0.1:{r_udp}"],
        )
        self.assertNotEqual(k_info2["tcp_port"], k_info["tcp_port"])

        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_authenticated",
            timeout=10.0,
            start_idx=r_mark2,
        )
        kotlin2.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == r_info["device_id"]
            and e.get("state") == "connected_authenticated",
            timeout=10.0,
        )

    def test_05_network_change_and_heartbeat_stale_recovery(self) -> None:
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        self.assertTrue(rust.cmd("network-changed")["ok"])
        self.assertTrue(kotlin.cmd("network-changed")["ok"])

        # Pause Kotlin JVM so heartbeats stall -> Rust detects stale socket and transitions to reconnecting
        r_mark = rust.mark()
        kotlin.pause()
        try:
            rust.wait_for(
                lambda e: e.get("event") == "state_changed"
                and e.get("device_id") == k_info["device_id"]
                and e.get("state") == "reconnecting",
                timeout=8.0,
                start_idx=r_mark,
            )
            r_mark2 = rust.mark()
        finally:
            kotlin.resume()

        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_authenticated",
            timeout=10.0,
            start_idx=r_mark2,
        )

    def test_06_bidirectional_battery(self) -> None:
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        r_mark = rust.mark()
        self.assertTrue(kotlin.cmd("battery 73 true")["ok"])
        ev_r, _ = rust.wait_for(
            lambda e: e.get("event") == "battery_updated"
            and e.get("device_id") == k_info["device_id"]
            and e.get("level") == 73,
            start_idx=r_mark,
        )
        self.assertTrue(ev_r["is_charging"])

        k_mark = kotlin.mark()
        self.assertTrue(rust.cmd("battery 91 false")["ok"])
        ev_k, _ = kotlin.wait_for(
            lambda e: e.get("event") == "battery_updated"
            and e.get("device_id") == r_info["device_id"]
            and e.get("level") == 91,
            start_idx=k_mark,
        )
        self.assertFalse(ev_k["is_charging"])

    def test_07_bidirectional_multifile_streaming(self) -> None:
        r_dl = self.tmp / "r_dl"
        k_dl = self.tmp / "k_dl"
        src = self.tmp / "src"
        src.mkdir()

        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", r_dl, ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", k_dl, ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        # Rust -> Kotlin (text + 10 MiB binary)
        f1 = src / "note.txt"
        f1.write_text("rust to kotlin payload\n")
        f2 = src / "large_rk.bin"
        f2.write_bytes(os.urandom(10 * 1024 * 1024))
        sha1, sha2 = sha256_file(f1), sha256_file(f2)

        r_mark = rust.mark()
        k_mark = kotlin.mark()
        res1 = rust.cmd(f"send {k_info['device_id']} {f1} {f2}")
        self.assertTrue(res1["ok"], res1)
        tid1 = res1["data"]["transfer_id"]

        rust.wait_for(lambda e: e.get("event") == "transfer_completed" and e.get("transfer_id") == tid1, timeout=20.0, start_idx=r_mark)
        k_done, _ = kotlin.wait_for(lambda e: e.get("event") == "transfer_completed" and e.get("transfer_id") == tid1, timeout=20.0, start_idx=k_mark)
        self.assertEqual(len(k_done["saved_paths"]), 2)
        self.assertEqual(sha256_file(k_dl / "note.txt"), sha1)
        self.assertEqual(sha256_file(k_dl / "large_rk.bin"), sha2)

        # Kotlin -> Rust (text + 10 MiB binary)
        f3 = src / "from_android.txt"
        f3.write_text("kotlin to rust payload\n")
        f4 = src / "large_kr.bin"
        f4.write_bytes(os.urandom(10 * 1024 * 1024))
        sha3, sha4 = sha256_file(f3), sha256_file(f4)

        r_mark2 = rust.mark()
        k_mark2 = kotlin.mark()
        res2 = kotlin.cmd(f"send {r_info['device_id']} {f3} {f4}")
        self.assertTrue(res2["ok"], res2)
        tid2 = res2["data"]["transfer_id"]

        kotlin.wait_for(lambda e: e.get("event") == "transfer_completed" and e.get("transfer_id") == tid2, timeout=20.0, start_idx=k_mark2)
        r_done, _ = rust.wait_for(lambda e: e.get("event") == "transfer_completed" and e.get("transfer_id") == tid2, timeout=20.0, start_idx=r_mark2)
        self.assertEqual(len(r_done["saved_paths"]), 2)
        self.assertEqual(sha256_file(r_dl / "from_android.txt"), sha3)
        self.assertEqual(sha256_file(r_dl / "large_kr.bin"), sha4)

    def test_08_mid_transfer_cancellation_and_cleanup(self) -> None:
        r_dl = self.tmp / "r_dl"
        k_dl = self.tmp / "k_dl"
        src = self.tmp / "src"
        src.mkdir()

        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", r_dl, ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", k_dl, ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        huge = src / "cancel_me_50m.bin"
        huge.write_bytes(b"\x5a" * (50 * 1024 * 1024))

        k_mark = kotlin.mark()
        r_mark = rust.mark()
        res = rust.cmd(f"send {k_info['device_id']} {huge}")
        self.assertTrue(res["ok"], res)
        tid = res["data"]["transfer_id"]

        rust.wait_for(
            lambda e: e.get("event") in ("transfer_started", "transfer_progress") and e.get("transfer_id") == tid,
            start_idx=r_mark,
        )
        c_res = rust.cmd(f"cancel {tid}")
        self.assertTrue(c_res["ok"], c_res)

        kotlin.wait_for(lambda e: e.get("event") == "transfer_cancelled" and e.get("transfer_id") == tid, timeout=10.0, start_idx=k_mark)
        time.sleep(0.2)
        part_files = list(k_dl.glob("*.armada.part"))
        self.assertEqual(part_files, [], f"Found leftover .armada.part files: {part_files}")

        # Verify control channel remains healthy after cancel
        k_mark2 = kotlin.mark()
        self.assertTrue(rust.cmd("battery 66 true")["ok"])
        kotlin.wait_for(
            lambda e: e.get("event") == "battery_updated" and e.get("level") == 66,
            start_idx=k_mark2,
        )

    def test_09_key_mismatch_rejection(self) -> None:
        k_data = self.tmp / "k_data"
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", k_data, self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        kotlin.kill()
        # Preserve device_id in identity.json, regenerate cert.pem + key.pem
        (k_data / "cert.pem").unlink()
        (k_data / "key.pem").unlink()

        kotlin2, k_info2 = self.spawn_kotlin("pixel-spoof", k_data, self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.assertEqual(k_info2["device_id"], k_info["device_id"])
        self.assertNotEqual(k_info2["cert_fingerprint"], k_info["cert_fingerprint"])

        r_mark = rust.mark()
        conn = rust.cmd(f"connect 127.0.0.1:{k_info2['tcp_port']}")
        self.assertFalse(conn["ok"])

        sec, _ = rust.wait_for(
            lambda e: e.get("event") == "security_error" and e.get("code") == "KEY_MISMATCH",
            start_idx=r_mark,
        )
        self.assertEqual(sec["device_id"], k_info["device_id"])

    def test_10_unpair_revocation(self) -> None:
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        k_mark = kotlin.mark()
        up = rust.cmd(f"unpair {k_info['device_id']}")
        self.assertTrue(up["ok"], up)
        kotlin.wait_for(
            lambda e: e.get("event") == "unpaired" and e.get("device_id") == r_info["device_id"],
            start_idx=k_mark,
        )

        # Reconnect afterwards should stay connected_unpaired and reject file sends
        r_mark = rust.mark()
        conn = rust.cmd(f"connect 127.0.0.1:{k_info['tcp_port']}")
        self.assertTrue(conn["ok"], conn)
        rust.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_unpaired",
            start_idx=r_mark,
        )
        f = self.tmp / "denied.txt"
        f.write_text("nope")
        denied = rust.cmd(f"send {k_info['device_id']} {f}")
        self.assertFalse(denied["ok"])

    def test_11_bidirectional_text_messages(self) -> None:
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        # Rust -> Kotlin
        r_mark = rust.mark()
        k_mark = kotlin.mark()
        text_rk = "hello \u2603 from rust"
        res1 = rust.cmd(f'send-message {k_info["device_id"]} "{text_rk}"')
        self.assertTrue(res1["ok"], res1)
        m1 = res1["data"]
        self.assertEqual(m1["direction"], "outgoing")
        self.assertEqual(m1["device_id"], k_info["device_id"])
        self.assertEqual(m1["text"], text_rk)

        ev_r_sent, _ = rust.wait_for(
            lambda e: e.get("event") == "message_sent" and e["message"]["id"] == m1["id"],
            start_idx=r_mark,
        )
        self.assertEqual(ev_r_sent["message"]["text"], text_rk)

        ev_k_recv, _ = kotlin.wait_for(
            lambda e: e.get("event") == "message_received" and e["message"]["id"] == m1["id"],
            start_idx=k_mark,
        )
        self.assertEqual(ev_k_recv["message"]["direction"], "incoming")
        self.assertEqual(ev_k_recv["message"]["device_id"], r_info["device_id"])
        self.assertEqual(ev_k_recv["message"]["text"], text_rk)

        # Kotlin -> Rust
        r_mark2 = rust.mark()
        k_mark2 = kotlin.mark()
        text_kr = "reply from android \u2713"
        res2 = kotlin.cmd(f'send-message {r_info["device_id"]} "{text_kr}"')
        self.assertTrue(res2["ok"], res2)
        m2 = res2["data"]
        self.assertEqual(m2["direction"], "outgoing")
        self.assertEqual(m2["device_id"], r_info["device_id"])
        self.assertEqual(m2["text"], text_kr)

        ev_k_sent, _ = kotlin.wait_for(
            lambda e: e.get("event") == "message_sent" and e["message"]["id"] == m2["id"],
            start_idx=k_mark2,
        )
        self.assertEqual(ev_k_sent["message"]["text"], text_kr)

        ev_r_recv, _ = rust.wait_for(
            lambda e: e.get("event") == "message_received" and e["message"]["id"] == m2["id"],
            start_idx=r_mark2,
        )
        self.assertEqual(ev_r_recv["message"]["direction"], "incoming")
        self.assertEqual(ev_r_recv["message"]["device_id"], k_info["device_id"])
        self.assertEqual(ev_r_recv["message"]["text"], text_kr)

        # History query on both sides
        r_hist = rust.cmd("messages")
        self.assertTrue(r_hist["ok"], r_hist)
        self.assertEqual([m["text"] for m in r_hist["data"]], [text_rk, text_kr])

        k_hist = kotlin.cmd(f'messages {r_info["device_id"]}')
        self.assertTrue(k_hist["ok"], k_hist)
        self.assertEqual([m["text"] for m in k_hist["data"]], [text_rk, text_kr])

        # Empty message rejected on both sides
        self.assertFalse(rust.cmd(f'send-message {k_info["device_id"]} ""')["ok"])
        self.assertFalse(kotlin.cmd(f'send-message {r_info["device_id"]} ""')["ok"])

    def test_12_sms_notification_and_reply_roundtrip(self) -> None:
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        # Android (Kotlin) sends an SMS/RCS notification with rich formatting to Linux (Rust)
        r_mark = rust.mark()
        res_notify = kotlin.cmd(
            f'sms-notify {r_info["device_id"]} thread:42 Alice "Bold RCS hello from Pixel!"',
            cmd_name="sms-notify",
        )
        self.assertTrue(res_notify["ok"], res_notify)

        ev_notif, _ = rust.wait_for(
            lambda e: e.get("event") == "sms_notification_received" and e["notification"]["thread_key"] == "thread:42",
            start_idx=r_mark,
        )
        notif = ev_notif["notification"]
        self.assertEqual(notif["sender_name"], "Alice")
        self.assertEqual(notif["body"], "Bold RCS hello from Pixel!")
        self.assertEqual(notif["transport"], "rcs")
        self.assertTrue(notif["can_reply"])
        self.assertEqual(notif["spans"][0]["style"], "bold")

        # Linux (Rust) sends a reply back to Android (Kotlin)
        k_mark = kotlin.mark()
        res_reply = rust.cmd(
            f'sms-reply {k_info["device_id"]} thread:42 "On my way!"',
            cmd_name="sms-reply",
        )
        self.assertTrue(res_reply["ok"], res_reply)
        req_id = res_reply["data"]["request_id"]

        ev_req, _ = kotlin.wait_for(
            lambda e: e.get("event") == "sms_reply_requested" and e["request"]["request_id"] == req_id,
            start_idx=k_mark,
        )
        self.assertEqual(ev_req["request"]["thread_key"], "thread:42")
        self.assertEqual(ev_req["request"]["body"], "On my way!")

        # Android (Kotlin) sends sms_reply_result back to Linux (Rust)
        r_mark2 = rust.mark()
        res_ack = kotlin.cmd(
            f'sms-reply-result {r_info["device_id"]} {req_id} thread:42 true "On my way!"',
            cmd_name="sms-reply-result",
        )
        self.assertTrue(res_ack["ok"], res_ack)

        ev_res, _ = rust.wait_for(
            lambda e: e.get("event") == "sms_reply_result" and e["result"]["request_id"] == req_id,
            start_idx=r_mark2,
        )
        self.assertTrue(ev_res["result"]["ok"])
        self.assertEqual(ev_res["result"]["transport"], "rcs")
        self.assertEqual(ev_res["result"]["message"]["body"], "On my way!")
        self.assertTrue(ev_res["result"]["message"]["is_outgoing"])

    def test_13_bidirectional_url_sharing_and_validation(self) -> None:
        rust, r_info = self.spawn_rust("fedora-r", self.tmp / "r_data", self.tmp / "r_dl", ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("pixel-k", self.tmp / "k_data", self.tmp / "k_dl", ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        # Kotlin -> Rust with title
        r_mark = rust.mark()
        k_mark = kotlin.mark()
        url_kr = "https://example.com/article?id=1&ref=armada"
        title_kr = "Great Article"
        res1 = kotlin.cmd(f'share-url {r_info["device_id"]} {url_kr} "{title_kr}"', cmd_name="share-url")
        self.assertTrue(res1["ok"], res1)
        s1 = res1["data"]
        self.assertEqual(s1["device_id"], r_info["device_id"])
        self.assertEqual(s1["url"], url_kr)
        self.assertEqual(s1["title"], title_kr)

        ev_k_sent, _ = kotlin.wait_for(
            lambda e: e.get("event") == "url_sent" and e["share"]["share_id"] == s1["share_id"],
            start_idx=k_mark,
        )
        self.assertEqual(ev_k_sent["share"]["url"], url_kr)

        ev_r_recv, _ = rust.wait_for(
            lambda e: e.get("event") == "url_shared" and e["share"]["share_id"] == s1["share_id"],
            start_idx=r_mark,
        )
        self.assertEqual(ev_r_recv["share"]["device_id"], k_info["device_id"])
        self.assertEqual(ev_r_recv["share"]["url"], url_kr)
        self.assertEqual(ev_r_recv["share"]["title"], title_kr)

        # Rust -> Kotlin with uppercase scheme normalization and no title
        r_mark2 = rust.mark()
        k_mark2 = kotlin.mark()
        res2 = rust.cmd(f'share-url {k_info["device_id"]} HTTPS://Rust-Lang.org/learn', cmd_name="share-url")
        self.assertTrue(res2["ok"], res2)
        s2 = res2["data"]
        self.assertEqual(s2["device_id"], k_info["device_id"])
        self.assertEqual(s2["url"], "https://Rust-Lang.org/learn")
        self.assertIsNone(s2.get("title"))

        rust.wait_for(
            lambda e: e.get("event") == "url_sent" and e["share"]["share_id"] == s2["share_id"],
            start_idx=r_mark2,
        )
        ev_k_recv, _ = kotlin.wait_for(
            lambda e: e.get("event") == "url_shared" and e["share"]["share_id"] == s2["share_id"],
            start_idx=k_mark2,
        )
        self.assertEqual(ev_k_recv["share"]["device_id"], r_info["device_id"])
        self.assertEqual(ev_k_recv["share"]["url"], "https://Rust-Lang.org/learn")
        self.assertIsNone(ev_k_recv["share"].get("title"))

        # Invalid URLs rejected locally on both sides without breaking session
        for bad in ("file:///etc/passwd", "javascript:alert(1)", "not-a-url"):
            self.assertFalse(rust.cmd(f'share-url {k_info["device_id"]} {bad}', cmd_name="share-url")["ok"])
            self.assertFalse(kotlin.cmd(f'share-url {r_info["device_id"]} {bad}', cmd_name="share-url")["ok"])

    def test_14_tailscale_discovery_and_address_exchange(self) -> None:
        kotlin, k_info = self.spawn_kotlin(
            "pixel-ts",
            self.tmp / "k_data",
            self.tmp / "k_dl",
            ["--port", "0", "--udp-port", "0", "--tailscale-self-ip", "100.73.237.55"],
            enable_tailscale=True,
        )
        self.assertTrue(k_info["tailscale"]["enabled"], k_info)
        self.assertTrue(k_info["tailscale"]["available"], k_info)
        self.assertEqual(k_info["tailscale"]["self_ip"], "100.73.237.55")

        rust, r_info = self.spawn_rust(
            "fedora-ts",
            self.tmp / "r_data",
            self.tmp / "r_dl",
            [
                "--port", "0",
                "--udp-port", "0",
                "--tailscale-self-ip", "100.80.34.26",
                "--tailscale-peer", f"127.0.0.1:{k_info['udp_port']}",
            ],
            enable_tailscale=True,
        )
        self.assertTrue(r_info["tailscale"]["enabled"], r_info)
        self.assertTrue(r_info["tailscale"]["available"], r_info)
        self.assertEqual(r_info["tailscale"]["self_ip"], "100.80.34.26")

        rust.wait_for(
            lambda e: e.get("event") == "discovered"
            and e.get("device_id") == k_info["device_id"]
            and e.get("source") == "tailscale",
            timeout=10.0,
        )
        kotlin.wait_for(
            lambda e: e.get("event") == "discovered" and e.get("device_id") == r_info["device_id"],
            timeout=10.0,
        )

        self.pair_nodes(rust, r_info, kotlin, k_info)

        ts_r = rust.cmd("tailscale")
        self.assertTrue(ts_r["ok"], ts_r)
        self.assertEqual(ts_r["data"]["self_ip"], "100.80.34.26")

        ts_k = kotlin.cmd("tailscale")
        self.assertTrue(ts_k["ok"], ts_k)
        self.assertEqual(ts_k["data"]["self_ip"], "100.73.237.55")

        peers_r = rust.cmd("peers")
        self.assertTrue(peers_r["ok"], peers_r)
        peer_k_on_r = next(p for p in peers_r["data"] if p["device_id"] == k_info["device_id"])
        self.assertEqual(peer_k_on_r["tailscale_address"], f"100.73.237.55:{k_info['tcp_port']}")
        self.assertEqual(peer_k_on_r["active_transport"], "lan")

        peers_k = kotlin.cmd("peers")
        self.assertTrue(peers_k["ok"], peers_k)
        peer_r_on_k = next(p for p in peers_k["data"] if p["device_id"] == r_info["device_id"])
        self.assertEqual(
            peer_r_on_k["tailscale_address"],
            {"host": "100.80.34.26", "port": r_info["tcp_port"]},
        )
        self.assertEqual(peer_r_on_k["active_transport"], "lan")

    def test_15_capabilities_and_form_factor_discovery_persistence_and_live_update(self) -> None:
        r_data = self.tmp / "r_data"
        r_dl = self.tmp / "r_dl"
        k_data = self.tmp / "k_data"
        k_dl = self.tmp / "k_dl"

        rust, r_info = self.spawn_rust(
            "fedora-laptop",
            r_data,
            r_dl,
            ["--port", "0", "--udp-port", "0", "--form-factor", "laptop"],
        )
        self.assertEqual(r_info["form_factor"], "laptop")
        self.assertEqual(r_info["capabilities"], ["files", "messages", "share_url"])
        r_udp = r_info["udp_port"]

        kotlin, k_info = self.spawn_kotlin(
            "galaxy-tab",
            k_data,
            k_dl,
            [
                "--port", "0",
                "--udp-port", "0",
                "--udp-target", f"127.0.0.1:{r_udp}",
                "--capabilities", "files,messages,share_url",
                "--form-factor", "tablet",
            ],
        )
        self.assertEqual(k_info["form_factor"], "tablet")
        self.assertEqual(k_info["capabilities"], ["files", "messages", "share_url"])

        disc_r, _ = rust.wait_for(
            lambda e: e.get("event") == "discovered" and e.get("device_id") == k_info["device_id"],
            timeout=10.0,
        )
        self.assertEqual(disc_r["form_factor"], "tablet")
        self.assertEqual(disc_r["capabilities"], ["files", "messages", "share_url"])

        disc_k, _ = kotlin.wait_for(
            lambda e: e.get("event") == "discovered" and e.get("device_id") == r_info["device_id"],
            timeout=10.0,
        )
        self.assertEqual(disc_k["form_factor"], "laptop")
        self.assertEqual(disc_k["capabilities"], ["files", "messages", "share_url"])

        self.pair_nodes(rust, r_info, kotlin, k_info)

        peers_r = rust.cmd("peers")
        tab_on_r = next(p for p in peers_r["data"] if p["device_id"] == k_info["device_id"])
        self.assertEqual(tab_on_r["form_factor"], "tablet")
        self.assertEqual(tab_on_r["capabilities"], ["files", "messages", "share_url"])

        peers_k = kotlin.cmd("peers")
        lap_on_k = next(p for p in peers_k["data"] if p["device_id"] == r_info["device_id"])
        self.assertEqual(lap_on_k["form_factor"], "laptop")
        self.assertEqual(lap_on_k["capabilities"], ["files", "messages", "share_url"])

        # Stop both; restart Rust alone and verify persisted metadata while tablet is offline
        kotlin.stop()
        rust.stop()

        rust2, _ = self.spawn_rust(
            "fedora-laptop",
            r_data,
            r_dl,
            ["--port", "0", "--no-udp", "--form-factor", "laptop"],
        )
        peers_r2 = rust2.cmd("peers")
        tab_offline = next(p for p in peers_r2["data"] if p["device_id"] == k_info["device_id"])
        self.assertEqual(tab_offline["form_factor"], "tablet")
        self.assertEqual(tab_offline["capabilities"], ["files", "messages", "share_url"])

        # Restart Kotlin (connects to Rust via remembered/explicit target) and live-update capabilities
        r2_info = rust2.cmd("info")["data"]
        r2_mark = rust2.mark()
        kotlin2, _ = self.spawn_kotlin(
            "galaxy-tab",
            k_data,
            k_dl,
            [
                "--port", "0",
                "--no-udp",
                "--capabilities", "files,messages,share_url",
                "--form-factor", "tablet",
            ],
        )
        conn_res = kotlin2.cmd(f"connect 127.0.0.1:{r2_info['tcp_port']}")
        self.assertTrue(conn_res["ok"], conn_res)
        rust2.wait_for(
            lambda e: e.get("event") == "state_changed"
            and e.get("device_id") == k_info["device_id"]
            and e.get("state") == "connected_authenticated",
            start_idx=r2_mark,
        )

        r2_cap_mark = rust2.mark()
        set_res = kotlin2.cmd("set-capabilities files,messages,share_url,sms", cmd_name="set-capabilities")
        self.assertTrue(set_res["ok"], set_res)
        cap_ev, _ = rust2.wait_for(
            lambda e: e.get("event") == "capabilities_updated" and e.get("device_id") == k_info["device_id"],
            start_idx=r2_cap_mark,
        )
        self.assertEqual(cap_ev["capabilities"], ["files", "messages", "share_url", "sms"])
        self.assertEqual(cap_ev["form_factor"], "tablet")

        peers_r2_after = rust2.cmd("peers")
        tab_updated = next(p for p in peers_r2_after["data"] if p["device_id"] == k_info["device_id"])
        self.assertEqual(tab_updated["capabilities"], ["files", "messages", "share_url", "sms"])

    def _strip_known_addresses(self, data_dir: Path, target_id: str) -> None:
        store_path = data_dir / "paired_devices.json"
        data = json.loads(store_path.read_text(encoding="utf-8"))
        for dev in data.get("devices", []):
            if dev.get("device_id") == target_id:
                dev["known_addresses"] = []
                dev["tailscale_address"] = None
        store_path.write_text(json.dumps(data, indent=2), encoding="utf-8")

    def _wait_peer_condition(self, proc: ArmadaProcess, target_id: str, pred, timeout: float = 12.0):
        deadline = time.monotonic() + timeout
        last_peer = None
        while time.monotonic() < deadline:
            res = proc.cmd("peers")
            if res.get("ok"):
                peer = next((p for p in res["data"] if p["device_id"] == target_id), None)
                last_peer = peer
                if peer is not None and pred(peer):
                    return peer
            time.sleep(0.15)
        self.fail(f"Timed out waiting for peer {target_id} condition on {proc.name}; last={last_peer}")

    def test_16_peer_relay_e2e_auto_upgrade_and_revocation(self) -> None:
        k_data = self.tmp / "phone_k_data"
        k_dl = self.tmp / "phone_k_dl"
        l_data = self.tmp / "laptop_r_data"
        l_dl = self.tmp / "laptop_r_dl"
        g_data = self.tmp / "geekom_r_data"
        g_dl = self.tmp / "geekom_r_dl"

        phone, p_info = self.spawn_kotlin("phone-k", k_data, k_dl, ["--port", "0", "--no-udp"])
        laptop, l_info = self.spawn_rust("laptop-r", l_data, l_dl, ["--port", "0", "--no-udp"])
        geekom, g_info = self.spawn_rust("geekom-r", g_data, g_dl, ["--port", "0", "--no-udp"])

        self.assertTrue(p_info["allow_peer_relay"], p_info)
        self.assertTrue(l_info["allow_peer_relay"], l_info)
        self.assertTrue(g_info["allow_peer_relay"], g_info)

        # Pair all three, then simulate traveling: phone <-> geekom lose direct addresses
        self.pair_nodes(phone, p_info, laptop, l_info)
        self.pair_nodes(laptop, l_info, geekom, g_info)
        self.pair_nodes(phone, p_info, geekom, g_info)

        phone.stop()
        geekom.stop()
        time.sleep(0.15)

        self._strip_known_addresses(k_data, g_info["device_id"])
        self._strip_known_addresses(g_data, p_info["device_id"])

        geekom2, _ = self.spawn_rust("geekom-r", g_data, g_dl, ["--port", "0", "--no-udp"])
        g2_info = geekom2.cmd("info")["data"]
        phone2, _ = self.spawn_kotlin("phone-k", k_data, k_dl, ["--port", "0", "--no-udp"])

        # Phone should discover Geekom via Laptop's relay_peers and connect E2E mTLS through Laptop
        g_on_p = self._wait_peer_condition(
            phone2,
            g_info["device_id"],
            lambda p: p.get("state") == "connected_authenticated"
            and p.get("active_transport") == "relay"
            and p.get("active_relay_device_id") == l_info["device_id"],
            timeout=15.0,
        )
        self.assertIn(l_info["device_id"], g_on_p["available_relay_peers"])

        p_on_g = self._wait_peer_condition(
            geekom2,
            p_info["device_id"],
            lambda p: p.get("state") == "connected_authenticated"
            and p.get("active_transport") == "relay"
            and p.get("active_relay_device_id") == l_info["device_id"],
            timeout=10.0,
        )
        self.assertEqual(p_on_g["known_addresses"], [], f"Relay poisoned known_addresses: {p_on_g}")
        self.assertIsNone(p_on_g.get("active_address"))

        # Bidirectional text messages over Relay
        g_mark = geekom2.mark()
        self.assertTrue(phone2.cmd(f'send-message {g_info["device_id"]} "hello geekom via laptop"', cmd_name="send-message")["ok"])
        ev_g, _ = geekom2.wait_for(
            lambda e: e.get("event") == "message_received"
            and e["message"]["text"] == "hello geekom via laptop",
            start_idx=g_mark,
            timeout=10.0,
        )
        self.assertEqual(ev_g["message"]["device_id"], p_info["device_id"])

        p_mark = phone2.mark()
        self.assertTrue(geekom2.cmd(f'send-message {p_info["device_id"]} "reply from geekom"', cmd_name="send-message")["ok"])
        ev_p, _ = phone2.wait_for(
            lambda e: e.get("event") == "message_received"
            and e["message"]["text"] == "reply from geekom",
            start_idx=p_mark,
            timeout=10.0,
        )
        self.assertEqual(ev_p["message"]["device_id"], g_info["device_id"])

        # Bidirectional file transfers (Phone -> Geekom AND Geekom -> Phone) over Relay with SHA-256 verification
        payload = bytes((i * 37) % 251 for i in range(192 * 1024))
        expected_sha = hashlib.sha256(payload).hexdigest()

        from_phone = self.tmp / "from_phone.bin"
        from_phone.write_bytes(payload)
        g_xfer_mark = geekom2.mark()
        send_p = phone2.cmd(f'send {g_info["device_id"]} "{from_phone}"', cmd_name="send")
        self.assertTrue(send_p["ok"], send_p)
        done_g, _ = geekom2.wait_for(
            lambda e: e.get("event") == "transfer_completed"
            and e.get("transfer_id") == send_p["data"]["transfer_id"],
            start_idx=g_xfer_mark,
            timeout=15.0,
        )
        saved_g = Path(done_g["saved_paths"][0])
        self.assertEqual(sha256_file(saved_g), expected_sha)

        from_geekom = self.tmp / "from_geekom.bin"
        from_geekom.write_bytes(payload)
        p_xfer_mark = phone2.mark()
        send_g = geekom2.cmd(f'send {p_info["device_id"]} "{from_geekom}"', cmd_name="send")
        self.assertTrue(send_g["ok"], send_g)
        done_p, _ = phone2.wait_for(
            lambda e: e.get("event") == "transfer_completed"
            and e.get("transfer_id") == send_g["data"]["transfer_id"],
            start_idx=p_xfer_mark,
            timeout=15.0,
        )
        saved_p = Path(done_p["saved_paths"][0])
        self.assertEqual(sha256_file(saved_p), expected_sha)

        # Add Geekom's direct LAN address on Phone -> network-changed auto-upgrades Relay -> LAN
        add_res = phone2.cmd(
            f'access-add {g_info["device_id"]} lan 127.0.0.1:{g2_info["tcp_port"]} "Home LAN"',
            cmd_name="access-add",
        )
        self.assertTrue(add_res["ok"], add_res)
        self.assertTrue(phone2.cmd("network-changed")["ok"])
        self._wait_peer_condition(
            phone2,
            g_info["device_id"],
            lambda p: p.get("state") == "connected_authenticated"
            and p.get("active_transport") == "lan",
            timeout=10.0,
        )

        # Pin relay route -> connect-route switches to Relay and network-changed stays on Relay
        relay_route = f'relay:{l_info["device_id"]}'
        self.assertTrue(phone2.cmd(f'access-prefer {g_info["device_id"]} {relay_route}', cmd_name="access-prefer")["ok"])
        self.assertTrue(phone2.cmd(f'connect-route {g_info["device_id"]} {relay_route}', cmd_name="connect-route")["ok"])
        self._wait_peer_condition(
            phone2,
            g_info["device_id"],
            lambda p: p.get("state") == "connected_authenticated"
            and p.get("active_transport") == "relay",
            timeout=10.0,
        )
        self.assertTrue(phone2.cmd("network-changed")["ok"])
        time.sleep(0.5)
        peers_still_relay = phone2.cmd("peers")
        g_still_relay = next(p for p in peers_still_relay["data"] if p["device_id"] == g_info["device_id"])
        self.assertEqual(g_still_relay["active_transport"], "relay")

        # Disable relay on Laptop -> tunnel tears down & explicit relay connect fails
        self.assertTrue(laptop.cmd("set-relay off", cmd_name="set-relay")["ok"])
        self._wait_peer_condition(
            geekom2,
            p_info["device_id"],
            lambda p: p.get("active_transport") != "relay",
            timeout=10.0,
        )
        # Re-connecting explicitly via relay while laptop has relay disabled must fail
        # First disable auto_lan + remove LAN method on phone so connect-route has no fallback
        lan_id = add_res["data"]["access_methods"][0]["id"]
        self.assertTrue(phone2.cmd(f'access-remove {g_info["device_id"]} {lan_id}', cmd_name="access-remove")["ok"])
        self.assertTrue(phone2.cmd(f'access-toggle {g_info["device_id"]} auto_lan off', cmd_name="access-toggle")["ok"])
        fail_res = phone2.cmd(f'connect-route {g_info["device_id"]} {relay_route}', cmd_name="connect-route")
        self.assertFalse(fail_res["ok"], f"Expected relay connect failure when disabled: {fail_res}")

    def test_17_multi_access_methods_persistence_and_fallback(self) -> None:
        r_data = self.tmp / "r_data_17"
        r_dl = self.tmp / "r_dl_17"
        k_data = self.tmp / "k_data_17"
        k_dl = self.tmp / "k_dl_17"

        rust, r_info = self.spawn_rust("geekom-17", r_data, r_dl, ["--port", "0", "--no-udp"])
        kotlin, k_info = self.spawn_kotlin("phone-17", k_data, k_dl, ["--port", "0", "--no-udp"])
        self.pair_nodes(rust, r_info, kotlin, k_info)

        # Configure saved methods on both sides: unreachable preferred custom + working LAN
        dead_port = 1
        r_add_dead = rust.cmd(
            f'access-add {k_info["device_id"]} custom 127.0.0.1:{dead_port} "Dead Route"',
            cmd_name="access-add",
        )
        self.assertTrue(r_add_dead["ok"], r_add_dead)
        dead_id_r = r_add_dead["data"]["access_methods"][0]["id"]

        r_add_lan = rust.cmd(
            f'access-add {k_info["device_id"]} lan 127.0.0.1:{k_info["tcp_port"]} "Home LAN"',
            cmd_name="access-add",
        )
        self.assertTrue(r_add_lan["ok"], r_add_lan)
        self.assertTrue(rust.cmd(f'access-prefer {k_info["device_id"]} {dead_id_r}', cmd_name="access-prefer")["ok"])

        k_add_ts = kotlin.cmd(
            f'access-add {r_info["device_id"]} tailscale 100.80.34.26:{r_info["tcp_port"]} "Tailscale"',
            cmd_name="access-add",
        )
        self.assertTrue(k_add_ts["ok"], k_add_ts)
        k_add_lan = kotlin.cmd(
            f'access-add {r_info["device_id"]} lan 127.0.0.1:{r_info["tcp_port"]} "Home LAN"',
            cmd_name="access-add",
        )
        self.assertTrue(k_add_lan["ok"], k_add_lan)
        k_lan_id = next(m["id"] for m in k_add_lan["data"]["access_methods"] if m["label"] == "Home LAN")
        self.assertTrue(kotlin.cmd(f'access-prefer {r_info["device_id"]} {k_lan_id}', cmd_name="access-prefer")["ok"])

        # Restart both and verify persisted access configs + fallback past dead preferred route
        rust.stop()
        kotlin.stop()

        kotlin2, _ = self.spawn_kotlin("phone-17", k_data, k_dl, ["--port", "0", "--no-udp"])
        k2_info = kotlin2.cmd("info")["data"]
        k_cfg = kotlin2.cmd(f'access-list {r_info["device_id"]}', cmd_name="access-list")
        self.assertTrue(k_cfg["ok"], k_cfg)
        self.assertEqual(len(k_cfg["data"]["access_methods"]), 2)
        self.assertEqual(k_cfg["data"]["preferred_access_method_id"], k_lan_id)

        rust2, _ = self.spawn_rust("geekom-17", r_data, r_dl, ["--port", "0", "--no-udp"])
        r_cfg = rust2.cmd(f'access-list {k_info["device_id"]}', cmd_name="access-list")
        self.assertTrue(r_cfg["ok"], r_cfg)
        self.assertEqual(len(r_cfg["data"]["access_methods"]), 2)
        self.assertEqual(r_cfg["data"]["preferred_access_method_id"], dead_id_r)

        # Update working LAN method on Rust to kotlin2's new ephemeral port; disable auto_lan to verify fallback uses saved LAN
        rust2.cmd(f'access-toggle {k_info["device_id"]} auto_lan off', cmd_name="access-toggle")
        old_lan_id = next(m["id"] for m in r_cfg["data"]["access_methods"] if m["label"] == "Home LAN")
        rust2.cmd(f'access-remove {k_info["device_id"]} {old_lan_id}', cmd_name="access-remove")
        self._strip_known_addresses(r_data, k_info["device_id"])
        rust2.cmd(
            f'access-add {k_info["device_id"]} lan 127.0.0.1:{k2_info["tcp_port"]} "Home LAN 2"',
            cmd_name="access-add",
        )
        self.assertTrue(rust2.cmd(f'connect-route {k_info["device_id"]}', cmd_name="connect-route")["ok"])
        self._wait_peer_condition(
            rust2,
            k_info["device_id"],
            lambda p: p.get("state") == "connected_authenticated"
            and p.get("active_transport") == "lan",
            timeout=10.0,
        )


if __name__ == "__main__":
    unittest.main()
