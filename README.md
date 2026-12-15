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
12. Android → Linux SMS/RCS notification mirroring & quick reply

---

## SMS & RCS Notification Mirroring

Armada can mirror incoming Android SMS, MMS, and RCS notifications to Linux with sender names, avatars, rich formatting, one-click OTP code copy, quick inline reply, and a dedicated **Armada SMS** chat window (`armada-ui --sms`).

### Android Setup
1. Open **Settings → SMS & RCS Mirroring** in the Armada Android app.
2. Enable **Mirror SMS & RCS Notifications**.
3. Tap **Notification Access** and enable Armada *(required to capture RCS, group chats, avatars, and RCS-preserving inline replies via Google Messages; on sideloaded APKs, tap App Info → ⋮ → Allow restricted settings first if blocked)*.
4. Optionally tap **SMS & Contacts Access** to view full SMS/MMS thread history, contact photos, and enable `SmsManager` fallback when no notification is active.

### Linux Desktop & Optional GNOME Shell Inline-Reply Extension
- **Out of the box**: `armada-daemon` posts `org.freedesktop.Notifications` alerts with sender avatars, rich markup, `"Copy <code>"` OTP actions, native `inline-reply` (KDE/SwayNC), or a `"Reply"` action opening a focused GTK4 quick-reply popup (GNOME). Clicking any notification opens the standalone **Armada SMS** split-view window.
- **GNOME Shell Inline Reply Extension (optional, GNOME 47–50)**: adds a native text input directly inside GNOME Shell's notification banner:
  ```bash
  ./linux/packaging/install-gnome-extension.sh
  # Log out and back in on Wayland, then:
  gnome-extensions enable armada-sms-reply@gammagamma.co
  ```
