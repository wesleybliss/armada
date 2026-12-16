# Armada (`com.gammagamma.armada`)

Lightweight, reliable cross-device connectivity between Linux (Fedora/GNOME) and Android, focused on redundant discovery, persistent cryptographic pairing, automatic reconnection, bidirectional streaming file transfers, quick text snippet messages, automatic browser link sharing, and battery reporting.

> Note: Optional **Tailscale** discovery, pairing, reconnection fallback, and LAN auto-upgrade are supported across Linux and Android when Tailscale is active (`Settings → Networking → Tailscale Support` or `--no-tailscale`).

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

## Installing a Release (Linux)

Download the package for your distro and architecture (`x86_64`/`amd64` or `aarch64`/`arm64`) from [GitHub Releases](https://github.com/wesleybliss/armada/releases). Every package includes `armada-daemon`, `armada-ui`, `armada-cli`, the systemd user unit + preset, D-Bus activation, desktop entry + icons, the `armada@gammagamma.co` GNOME Shell extension, Nautilus right-click integration, and the `firewalld` service definition.

- **Fedora / RHEL (`dnf`)**:
  ```bash
  sudo dnf install ./armada-*.rpm
  sudo firewall-cmd --add-service=armada --permanent && sudo firewall-cmd --reload
  # If you previously ran install-gnome-extension.sh locally, remove the ~/.local copy so it doesn't shadow the RPM:
  rm -rf ~/.local/share/gnome-shell/extensions/armada@gammagamma.co
  systemctl --user enable --now armada-daemon.service
  # After logging out and back in on Wayland (if newly installed):
  gnome-extensions enable armada@gammagamma.co
  ```
- **Debian / Ubuntu (`apt`)**:
  ```bash
  sudo apt install ./armada_*.deb
  systemctl --user enable --now armada-daemon.service
  ```
- **Arch Linux (`pacman`)**:
  ```bash
  sudo pacman -U ./armada-*.pkg.tar.zst
  systemctl --user enable --now armada-daemon.service
  ```

### Cutting a Release

`bin/release.sh` bumps `[workspace.package].version` in `linux/Cargo.toml`, commits it, creates tag `vX.Y.Z`, and pushes both to trigger `.github/workflows/release.yml` (which builds `.rpm`, `.deb`, `.pkg.tar.zst`, `.tar.gz`, `.zip`, and `SHA256SUMS` for `x86_64` and `aarch64`):

```bash
./bin/release.sh            # 0.1.0 -> 0.1.1 (patch)
./bin/release.sh --minor    # 0.1.0 -> 0.2.0
./bin/release.sh --major    # 0.1.0 -> 1.0.0
./bin/release.sh -n         # dry run
```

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

Run the automated 14-scenario Rust ↔ Kotlin interop suite (requires `armada-cli` and `android/cli` built):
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
13. Bidirectional link sharing (`share_url`) & validation
14. Tailscale unicast UDP probing, `hello.tailscale_ip` exchange, & `tailscale_address` persistence

---

## SMS & RCS Notification Mirroring

Armada can mirror incoming Android SMS, MMS, and RCS notifications to Linux with sender names, avatars, rich formatting, one-click OTP code copy, quick inline reply, and a dedicated **Armada SMS** chat window (`armada-ui --sms`).

### Android Setup
1. Open **Settings → SMS & RCS Mirroring** in the Armada Android app.
2. Enable **Mirror SMS & RCS Notifications**.
3. Tap **Notification Access** and enable Armada *(required to capture RCS, group chats, avatars, and RCS-preserving inline replies via Google Messages; on sideloaded APKs, tap App Info → ⋮ → Allow restricted settings first if blocked)*.
4. Optionally tap **SMS & Contacts Access** to view full SMS/MMS thread history, contact photos, and enable `SmsManager` fallback when no notification is active.

### Linux Desktop & GNOME Shell Extension
- **Out of the box**: `armada-daemon` posts `org.freedesktop.Notifications` alerts with sender avatars, rich markup, `"Copy <code>"` OTP actions, native `inline-reply` (KDE/SwayNC), or a `"Reply"` action opening a focused GTK4 quick-reply popup (GNOME). Clicking any notification opens the standalone **Armada SMS** split-view window.
- **Armada GNOME Shell Extension (`armada@gammagamma.co`, GNOME 47–51)**:
  - **Quick Settings "Armada" panel tile**: shows connected devices with live battery icons & percentage tooltips, unread SMS badge, active file transfers with cancel controls, inline pairing approval/rejection, `RCS Messages`, `Messages`, `Send Clipboard`, `Send Files`, `Scan for Devices`, `Open Downloads`, and `Open Armada`.
  - **Optional Top-Bar Device Indicators**: switch in extension preferences (`gnome-extensions prefs armada@gammagamma.co`) to show per-device top-bar icons with compact action menus.
  - **Native SMS/RCS Inline Reply, Pairing, & Low Battery Notifications**: puts a native text entry + OTP copy button right inside GNOME Shell notification banners, interactive Approve/Reject buttons on pairing notifications, and configurable low-battery alerts.
  - **Global Keyboard Shortcuts & Nautilus Integration**: bind shortcuts in preferences and send files directly via right-click in GNOME Files (when `nautilus-python` is installed).
  ```bash
  ./linux/packaging/install-gnome-extension.sh
  # Log out and back in on Wayland if newly installed, then:
  gnome-extensions enable armada@gammagamma.co
  ```
- **Testing the extension without logging out**: run an isolated nested GNOME Shell session (`dbus-run-session` + temporary `XDG_DATA_HOME` / `XDG_CONFIG_HOME`, leaving your desktop session and `dconf` untouched):
  ```bash
  # Interactive windowed Wayland session (requires Fedora's `mutter-devkit` package)
  ./linux/packaging/test-gnome-extension.sh --windowed --demo-sms

  # Or use your real compiled `armada-daemon` instead of the mock daemon
  ./linux/packaging/test-gnome-extension.sh --windowed --real-daemon

  # Automated headless virtual-monitor test suite (no extra packages needed)
  ./linux/packaging/test-gnome-extension.sh --headless
  ```
