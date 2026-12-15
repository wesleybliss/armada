# Armada (`com.gammagamma.armada`)

Lightweight, reliable cross-device connectivity between Linux (Fedora/GNOME) and Android, focused on redundant discovery, persistent cryptographic pairing, automatic reconnection, bidirectional streaming file transfers, quick text snippet messages, and battery reporting.

> Note: Tailscale integration is intentionally deferred to a follow-up phase.

---

## Architecture

Armada strictly separates networking, device/session management, and UI:

```text
armada/
├── docs/PROTOCOL.md            # Canonical Armada Wire Protocol v1 spec
├── linux/
│   ├── crates/armada-core/     # Rust networking, ECDSA P-256 mTLS, discovery (Avahi + UDP),
│   │                           # Netlink monitor, UPower battery, transfer engine, state machine
│   ├── crates/armada-cli/      # Rust CLI & JSON-lines test harness
│   ├── crates/armada-daemon/   # Background daemon exposing com.gammagamma.armada.Daemon on D-Bus
│   ├── crates/armada-ui/       # GTK4 + libadwaita desktop app (D-Bus client only)
│   └── packaging/              # systemd user unit + XDG .desktop entry
├── android/
│   ├── core/                   # Shared Kotlin networking, ECDSA P-256 mTLS, UDP discovery,
│   │                           # transfer engine, and connection state machine
│   ├── cli/                    # Kotlin/JVM CLI & JSON-lines test harness
│   └── app/                    # Android foreground service, NsdManager, BatteryManager,
│                               # ConnectivityManager, DataStore, Jetpack Compose Material 3 UI
└── tests/interop/
    └── test_rust_kotlin_interop.py  # Live Rust <-> Kotlin cross-platform integration suite
```

### Wire Protocol Summary
- **Identity & Security**: Persistent UUIDv4 + self-signed ECDSA P-256 X.509 certificate; mutual TLS (TLS 1.3/1.2) on TCP port `51716` with SHA-256 certificate fingerprint pinning and 8-digit SAS verification (`XXXX-XXXX`).
- **Stream Multiplexing**: `0x01` length-prefixed JSON control stream; `0x02` dedicated streaming file data channels (`64 KiB` chunks + SHA-256 verification) so large transfers never block heartbeats.
- **Discovery & Recovery**: mDNS (`_armada._tcp` via Avahi on Linux and `NsdManager` on Android) + UDP discovery fallback (`51717`), plus remembered-address-first reconnection with exponential backoff and network-change probing.

---

## Building & Running

### Linux (Fedora)

System dependencies (for `armada-ui`):
```bash
sudo dnf install -y gtk4-devel libadwaita-devel
```

Build and test the entire Rust workspace:
```bash
cd linux
cargo test --workspace
cargo build --workspace
```

Run the background daemon and GTK4/libadwaita desktop UI:
```bash
# Terminal 1: background daemon (D-Bus: com.gammagamma.armada.Daemon)
./linux/target/debug/armada-daemon

# Terminal 2: desktop UI
./linux/target/debug/armada-ui
```

#### Fedora Firewall (Required for LAN Phone ↔ PC Discovery & Transfers)
Allow Armada's TCP control/transfer port (`51716`) and UDP discovery port (`51717`) on your active `firewalld` zone:
```bash
sudo firewall-cmd --add-port=51716/tcp --add-port=51717/udp --permanent
sudo firewall-cmd --reload
```
*(Avahi `mdns` is already enabled in the default Fedora Workstation zone.)*

#### Optional: Install Systemd User Service & Desktop Entry
```bash
mkdir -p ~/.local/bin ~/.config/systemd/user ~/.local/share/applications ~/.local/share/icons
cp linux/target/debug/armada-daemon linux/target/debug/armada-ui ~/.local/bin/
cp linux/packaging/armada-daemon.service ~/.config/systemd/user/
cp linux/packaging/com.gammagamma.armada.Desktop.desktop ~/.local/share/applications/
cp -r linux/packaging/icons/hicolor ~/.local/share/icons/
systemctl --user daemon-reload
systemctl --user enable --now armada-daemon.service
```

---

### Android & JVM CLI

Build unit tests, JVM CLI distribution, and Android debug APK:
```bash
cd android
./gradlew test :cli:installDist :app:assembleDebug
```

Debug APK output:
- `android/app/build/outputs/apk/debug/app-debug.apk`

Install onto a connected Android device via `adb`:
```bash
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
```

---

## CLI Harnesses & Live Cross-Platform Interop Tests

Run both CLI harnesses interactively:
```bash
# Rust
./linux/target/debug/armada-cli --name fedora-cli --port 0 --udp-port 0 --no-mdns

# Kotlin
./android/cli/build/install/cli/bin/cli --name android-cli --port 0 --udp-port 0 --no-mdns
```

Run the automated 11-scenario Rust ↔ Kotlin interop suite (requires `armada-cli` and `android/cli` built):
```bash
python3 tests/interop/test_rust_kotlin_interop.py -v
```

Covered scenarios:
1. UDP discovery & resolution
2. mTLS handshake, SAS matching, pairing approval, & unpaired auth gate enforcement
3. Persistence & remembered-address direct reconnect with discovery disabled
4. Port-change rediscovery & automatic reconnection
5. `network-changed` trigger & heartbeat stale socket eviction/recovery
6. Bidirectional battery status updates
7. Bidirectional multi-file `10 MiB` streaming transfers with SHA-256 verification
8. Mid-transfer cancellation & `.armada.part` cleanup
9. Key-mismatch spoof rejection (`KEY_MISMATCH`)
10. Unpairing & trust revocation
11. Bidirectional text snippet messages & validation
