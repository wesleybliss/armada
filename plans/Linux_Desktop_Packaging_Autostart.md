# Linux Desktop Packaging & Daemon Autostart

**Status:** Draft — ready when packaging for release. Neon review was skipped (Gemini usage limit; retry after 2026-12-19 if desired).

## Objective

Define how packaged Linux releases (Fedora/DNF first, Debian/APT second) install Armada so the networking daemon starts with the user session, independent of the GTK UI — following the KDE Connect pattern (always-on session daemon + UI client).

## Goals

- Daemon auto-starts at graphical/login session for each user who has Armada installed
- UI never owns daemon lifetime; closing the window must leave transfers/discovery running
- Package installs system paths (`/usr/bin`, `/usr/lib/systemd/user`, `/usr/share/...`), not `~/.local`
- Users can disable autostart via `systemctl --user disable armada-daemon.service`
- Opening the UI can still start the daemon if it is not running (D-Bus activation)

## Non-goals

- Flatpak/Snap sandbox packaging (defer; note friction with D-Bus + Avahi + ports)
- Windows/macOS packaging
- Android Play Store / F-Droid release packaging
- Changing wire protocol or feature set

## Current state

| Piece | Location | Notes |
|---|---|---|
| Daemon | `linux/crates/armada-daemon` | Session D-Bus `com.gammagamma.armada.Daemon` at `/com/gammagamma/armada/Daemon` |
| UI | `linux/crates/armada-ui` | D-Bus client only; APP_ID `com.gammagamma.armada.Desktop` |
| User unit stub | [`linux/packaging/armada-daemon.service`](../linux/packaging/armada-daemon.service) | `Type=simple`, `ExecStart=%h/.local/bin/armada-daemon`, `WantedBy=default.target` |
| Desktop entry | [`linux/packaging/com.gammagamma.armada.Desktop.desktop`](../linux/packaging/com.gammagamma.armada.Desktop.desktop) | `Exec=armada-ui` only |
| Dev install | README | Manual copy to `~/.local` + `systemctl --user enable --now` |
| Firewall | README | TCP `51716`, UDP `51717` |

## Architecture (release shape)

### 1. systemd user unit

Ship at `/usr/lib/systemd/user/armada-daemon.service`:

- Prefer `Type=dbus` with `BusName=com.gammagamma.armada.Daemon` once verified; `Type=simple` is acceptable for an initial packaged cut
- `ExecStart=/usr/bin/armada-daemon`
- `Restart=on-failure`
- Ordering: `After=` network / Avahi as needed; prefer a portable `WantedBy` that works on GNOME and KDE (`default.target` vs `graphical-session.target` — decide during implementation smoke tests)
- Do **not** use XDG autostart as the primary path (cleaner enable/disable than KDE Connect’s historical dual XDG + D-Bus setup)

### 2. D-Bus session service

Ship at `/usr/share/dbus-1/services/com.gammagamma.armada.Daemon.service`:

```
[D-BUS Service]
Name=com.gammagamma.armada.Daemon
Exec=/usr/bin/armada-daemon
SystemdService=armada-daemon.service
```

Activates the daemon when the UI (or another client) requests the bus name if the unit is not already running.

### 3. Desktop entry

Ship at `/usr/share/applications/com.gammagamma.armada.Desktop.desktop`:

- `Exec=armada-ui` only — no daemon spawn in `Exec`
- Install icons under `/usr/share/icons/...` when available

### 4. How this compares to KDE Connect

KDE Connect typically combines:

1. XDG autostart desktop file (often turned into a generated user unit at login)
2. D-Bus activation so tray/UI can wake `kdeconnectd`

Armada’s preferred release shape: **systemd user unit + D-Bus activation**, skipping XDG autostart as the main mechanism so users get a single `systemctl --user` knob.

## Packaging deliverables

### Fedora (RPM / DNF) — primary

- Spec (or cargo-generated package) installing binaries + unit + D-Bus service + desktop file + icons
- Runtime deps as needed: gtk4, libadwaita, avahi, dbus, upower
- Firewall: ship a `firewalld` service XML and/or document ports `51716/tcp` + `51717/udp`
- User-unit enablement: package preset or `%systemd_user_post` / documented enable; prefer enabled-by-default for a connectivity app

### Debian/Ubuntu (deb / APT) — secondary

- Same file layout under Debian packaging conventions
- `dh_installsystemduser` (or equivalent) for the user unit

### Dev convenience (keep)

- Retain `linux/packaging/*` stubs and README `~/.local` instructions for contributors
- Packaged unit uses `/usr/bin/armada-daemon`; local-dev copies may keep `%h/.local/bin` in README-only instructions

## Implementation checklist (when ready)

1. Harden packaged unit: absolute `/usr/bin/armada-daemon`, prefer `Type=dbus` + `BusName`, confirm `WantedBy` target
2. Add D-Bus activation `.service` file under `linux/packaging/`
3. Verify daemon claims the bus name before it is considered ready (`Type=dbus` requirement)
4. UI: tolerate daemon-down; rely on D-Bus activation — do not `exec` the daemon from the UI
5. AppStream metainfo + icons if shipping to repos
6. RPM packaging first; deb second; optional CI artifacts
7. Firewall packaging notes / `firewalld` XML
8. Smoke tests:
   - Fresh user session → daemon running without opening UI
   - `systemctl --user disable --now armada-daemon` → UI open still activates via D-Bus
   - Transfers survive UI quit

## Risks / open questions

- `WantedBy=default.target` vs `graphical-session.target` portability across GNOME (systemd-managed session) and other DEs
- Whether switching to `Type=dbus` needs any daemon startup-order changes
- `firewalld`: auto-open ports vs document-only (security tradeoff)
- Flatpak later: will need talk-name / portal policy; do not block RPM/deb on that

## Success criteria

- After `dnf install armada` (or equivalent) and logout/login, `armada-daemon` is running without launching the UI
- `armada-ui` works as a client; quitting it does not stop the daemon
- `systemctl --user disable --now armada-daemon` stops autostart; D-Bus activation still works when a client requests the bus name
- Packaged paths do not depend on `~/.local/bin`
