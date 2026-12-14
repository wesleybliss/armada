# Project: Lightweight Cross-Device Connectivity

## Objective

Build a lightweight, reliable alternative to KDE Connect from scratch, targeting Android and Linux (initially Fedora/GNOME).

The goal is not to recreate KDE Connect's entire feature set. Focus on a small number of core features implemented with a particular emphasis on reliable device discovery, persistent pairing, automatic reconnection, and file sharing.

No KDE Connect protocol compatibility is required.

## 1. Technology Stack

### Linux
- Rust for the networking daemon and core functionality.
- Avahi for mDNS/DNS-SD discovery.
- D-Bus for communication with the desktop environment.
- GTK4/libadwaita for the desktop UI (keep UI separate from networking logic).
- UPower for local battery information.

### Android
- Kotlin.
- Native Android APIs wherever possible.
- NsdManager for mDNS/DNS-SD discovery.
- ConnectivityManager for network change detection.
- BatteryManager for battery information.
- Foreground service for maintaining connectivity when permitted by Android.
- DataStore or Room for persistent device identities and pairing information.

## 2. Core Architecture

Separate the application into three components:

1. **Networking daemon:** Handles discovery, connections, authentication, device status, and file transfers.
2. **Device manager:** Maintains device identities, pairing state, connection state, and reconnection logic.
3. **Frontend:** Displays devices, battery status, and file transfer progress.

Discovery must be independent of the UI lifecycle.

On Linux, the networking service should start automatically with the user session. On Android, background execution must respect Android's foreground service and battery optimization requirements.

## 3. Device Discovery

Implement redundant discovery mechanisms.

### Primary: mDNS / DNS-SD
- Advertise a custom service, e.g. `_yourapp._tcp.local`.
- Include device UUID, protocol version, and listening port in service metadata.
- Use Avahi on Linux and NsdManager on Android.
- Handle service registration, resolution, disappearance, and network changes.

### Secondary: UDP discovery
- Implement UDP broadcast as a fallback.
- Broadcast a lightweight discovery packet every 15–30 seconds.
- Listen for broadcasts and respond with device identity and connection information.
- Handle multiple network interfaces and subnet changes.

### Persistent Connection Recovery
Discovery must not be the only way paired devices reconnect.

- Remember previously observed IP addresses and ports.
- Attempt direct reconnection to known addresses first.
- Fall back to discovery when direct connections fail.
- Update stored addresses when devices are rediscovered.
- Implement exponential reconnect backoff.
- Detect network changes and restart relevant discovery operations.
- Handle stale connections and automatically recover without requiring users to restart either application.

Device identity must be based on a persistent UUID and cryptographic credentials, never an IP address or hostname.

## 4. Pairing and Security

Implement secure, persistent device pairing.

- Generate a UUID and public/private keypair on first launch.
- Exchange public keys during initial pairing.
- Require explicit user approval for new pairing requests.
- Persist trusted public keys.
- Authenticate subsequent connections cryptographically.
- Encrypt all device communications using TLS or an equivalent authenticated encrypted transport.
- Never trust a device solely because it is on the same LAN.
- Support revoking previously paired devices.

Pairing should only happen once unless the user explicitly removes a device.

## 5. Connection Management

- Use TCP for persistent device connections.
- Maintain authenticated connections when practical.
- Implement heartbeat/keepalive handling.
- Detect disconnections and recover automatically.
- Handle devices sleeping, waking, changing networks, and receiving new IP addresses.
- Ensure discovery, connection, and pairing state remain synchronized.
- Make connection recovery resilient to application restarts.

## 6. File Sharing

Support bidirectional file transfers.

Requirements:
- Send files from Android to Linux and Linux to Android.
- Stream files rather than loading them entirely into memory.
- Support multiple files.
- Display transfer progress.
- Support cancellation.
- Handle interrupted transfers gracefully.
- Use authenticated transfer requests.
- Avoid blocking the main application or networking threads.

A lightweight HTTP-based transfer mechanism is acceptable, provided authentication and transport encryption are properly implemented.

## 7. Battery Status

Android should report:
- Battery percentage.
- Charging status.

Use Android BatteryManager and event-driven updates where possible.

Send updates when battery state changes, with occasional refreshes as a fallback.

Linux should display the remote device's latest reported battery status.

Also use UPower to report Linux battery information to Android.

## 8. Tailscale Integration (Enhancement)

Tailscale should be an optional secondary networking mechanism, NOT a core dependency.

Requirements:
- Detect whether Tailscale is available.
- Discover or obtain the device's Tailscale IP when available.
- Support direct connections over the tailnet.
- Prefer LAN connections when both devices share a local network.
- Fall back to Tailscale when LAN connectivity is unavailable.
- Automatically switch connection paths when network conditions change.

The application must work fully on a local network without Tailscale installed or connected.

Do not require the phone to remain connected to Tailscale.

## 9. Initial UI

Keep the interface minimal.

Display:
- Paired devices.
- Online/offline/connecting status.
- Battery percentage and charging indicator.
- File sharing action.
- Incoming and outgoing transfer progress.
- Pairing requests.
- Device removal/unpairing.

Avoid building a general-purpose messaging, notification, clipboard, or remote-control application in the initial release.

## 10. Reliability Requirements

Reliability is the primary design objective.

Specifically:
- No requirement to open both applications to restore connectivity.
- No manual disconnect/reconnect workflow.
- No reliance on a single discovery mechanism.
- No dependence on stable IP addresses.
- Correct handling of Wi-Fi disconnects and reconnects.
- Correct handling of sleep/wake cycles.
- Correct handling of network interface changes.
- Persistent pairing across application restarts.
- Automatic recovery from stale connections.
- Clear logging for discovery, connection, and authentication events.

Build automated tests for discovery, reconnection, pairing, and interrupted transfers.

## 11. Implementation Phases

### Phase 1: Networking Foundation
- Establish project structure and shared protocol definitions.
- Implement device identity.
- Implement mDNS discovery on both platforms.
- Implement UDP fallback.
- Implement connection establishment and authentication.
- Implement persistent pairing.

### Phase 2: Connection Reliability
- Implement connection monitoring.
- Implement automatic reconnection.
- Implement remembered-address fallback.
- Handle network changes and interface changes.
- Test sleep/wake and application restart scenarios.

### Phase 3: Core Features
- Implement bidirectional file sharing.
- Implement battery reporting.
- Implement basic desktop and Android interfaces.

### Phase 4: Tailscale
- Add optional Tailscale connectivity.
- Implement LAN-first connection selection and fallback.
- Test switching between LAN and tailnet connections.

### Phase 5: Polish
- Improve transfer UX.
- Add diagnostics and connection logging.
- Test on different Wi-Fi networks and access points.
- Optimize background operation and battery consumption.

## 12. Architectural Principles

- Keep the networking protocol independent of either platform.
- Keep discovery independent of connection management.
- Keep connection management independent of the UI.
- Prefer native platform APIs over custom implementations.
- Minimize dependencies.
- Use explicit, versioned protocol messages.
- Make reconnection and recovery first-class features.
- Design for extensibility without implementing unnecessary features prematurely.

The initial deliverable should be a working Android/Linux application with reliable discovery, persistent pairing, automatic reconnection, bidirectional file sharing, and battery reporting.
