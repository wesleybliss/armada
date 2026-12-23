# Armada Wire Protocol & Architecture Specification (v1)

Namespace: `com.gammagamma.armada`
Protocol Version: `1`
Default TCP Port: `51716` (mTLS control & file data streams)
Default UDP Port: `51717` (LAN broadcast/unicast discovery fallback)
mDNS Service Type: `_armada._tcp` (Avahi) / `_armada._tcp.` (Android `NsdManager`)

---

## 1. Identity & Cryptography

- **Device ID**: Persistent UUID v4 string in lowercase hyphenated canonical form (e.g., `550e8400-e29b-41d4-a716-446655440000`), generated once on first launch and persisted.
- **Keypair & Certificate**:
  - Algorithm: **ECDSA P-256 (`secp256r1`)** with `SHA256withECDSA`.
  - Self-signed X.509 v3 certificate with 10-year validity (`notBefore = now - 1 day`, `notAfter = now + 3650 days`).
  - Subject & Issuer CN: `<device_id>`.
  - Subject Alternative Names (SAN):
    - `URI:urn:uuid:<device_id>`
    - `DNS:<device_id>.armada.local`
  - Key Usage: `digitalSignature`, `keyEncipherment` (optional); Extended Key Usage: `serverAuth`, `clientAuth`.
- **Fingerprints**:
  - `cert_fingerprint`: lowercase 64-character hex of `SHA-256(cert_der)`.
  - `spki_fingerprint`: lowercase 64-character hex of `SHA-256(subjectPublicKeyInfo_der)`.
- **Verification Code (SAS)**:
  1. Take the two `cert_fingerprint` strings (`fp_a`, `fp_b`), both lowercase 64-char hex.
  2. Sort lexicographically ascending: `let (first, second) = if fp_a <= fp_b { (fp_a, fp_b) } else { (fp_b, fp_a) };`
  3. Compute `digest = SHA256(utf8(format!("{first}:{second}")))`.
  4. `n = u32::from_be_bytes(digest[0..4]) % 100_000_000`.
  5. Format as 8 digits with hyphen: `format!("{:04}-{:04}", n / 10_000, n % 10_000)`.

---

## 2. Transport & Mutual TLS (mTLS)

Every TCP connection to `<tcp_port>` uses **Mutual TLS (TLS 1.3 or TLS 1.2)**:
- Both server and client MUST present their self-signed X.509 certificate.
- Server MUST require client authentication (`needClientAuth = true` / `client_auth_mandatory = true`).
- Both sides verify the TLS `CertificateVerify` signature and check certificate structural validity / expiration (`notBefore <= now <= notAfter`). Standard CA chain verification is replaced by Armada's **fingerprint pinning + explicit user pairing**.
- Immediately after handshake completion, both sides extract the peer's `cert_fingerprint` (`SHA-256` of leaf DER certificate).

### Stream Type Preamble (1 byte)

Immediately after the mTLS handshake, the **initiating (client)** side sends a single byte indicating the stream role:

| Byte | Stream Role | Description |
|---|---|---|
| `0x01` | Control Stream | Persistent bidirectional JSON message framing |
| `0x02` | File Data Stream | Dedicated unidirectional upload stream for a single file transfer item |
| `0x03` | Relay Stream | End-to-end encrypted tunnel forwarded through a paired relay peer |

### Peer Relay Stream (`0x03`)

Any paired device with `allow_peer_relay = true` (enabled by default) can forward streams between two other devices that are **both** paired with it. Because the initiator performs a full inner mTLS handshake with the target inside the outer mTLS session, the relay only sees ciphertext and cannot decrypt or tamper with traffic.

1. Initiator opens an outer mTLS connection to the relay's TCP port, verifies the relay's pinned `cert_fingerprint`, and writes byte `0x03`.
2. Initiator writes a length-prefixed JSON `RelayStreamRequest`:
```json
{
  "version": 1,
  "target_device_id": "target-uuid",
  "hop_limit": 1,
  "visited": ["initiator-uuid"]
}
```
3. Relay validates:
   - `allow_peer_relay` is enabled locally.
   - Outer TLS peer fingerprint belongs to a paired device (`caller_id`).
   - `target_device_id` belongs to a paired device (`target_id`), `target_id != local_device_id`, `target_id != caller_id`, and `target_id` is not in `visited`.
   - Active relay tunnels `< 32` (`MAX_CONCURRENT_RELAYS`).
4. Relay dials a raw TCP socket to `target_id`'s best **direct** address (never chaining through another relay).
5. On success, relay writes `RelayStreamResponse { "ok": true, "error": null }`, flushes, and copies bytes bidirectionally between the outer TLS stream and the target TCP socket. On failure, relay writes `RelayStreamResponse { "ok": false, "error": "..." }` and closes the outer stream.
6. Initiator performs an inner mTLS handshake with `target_id` over the relayed byte stream, verifies `target_id`'s pinned `cert_fingerprint`, and then sends a normal stream preamble (`0x01` for control or `0x02` for reverse/forward file data).
7. Disabling `allow_peer_relay` or unpairing either `caller_id` or `target_id` immediately terminates matching active relay tunnels.

---

## 3. Control Stream Framing & Messages (`0x01`)

### Wire Framing
Each message is framed as:
```text
[4-byte big-endian unsigned int: len] [len bytes of UTF-8 JSON]
```
Constraint: `1 <= len <= 1_048_576` (1 MiB max). Any frame outside this range MUST fail and close the stream.

### JSON Envelope
```json
{
  "v": 1,
  "id": "uuid-v4-or-unique-msg-id",
  "ts": 1700000000000,
  "type": "hello",
  "payload": { ... }
}
```
- `v`: integer `1`.
- `id`: unique message identifier string.
- `ts`: Unix timestamp in milliseconds (`i64`).
- `type`: snake_case discriminator string.
- `payload`: JSON object specific to `type`. Readers MUST ignore unknown fields for forward compatibility.

### Control Message Types

1. `hello` (MUST be the first control message sent by BOTH sides immediately after `0x01` preamble):
```json
{
  "device_id": "uuid",
  "device_name": "fedora-laptop",
  "device_type": "linux", // "linux" | "android"
  "protocol_version": 1,
  "tcp_port": 51716,
  "cert_fingerprint": "<64-hex>",
  "tailscale_ip": "100.80.34.26", // optional; omitted or null when unavailable/disabled
  "capabilities": ["files", "messages", "share_url"], // optional; omitted or null on legacy peers
  "form_factor": "laptop", // optional ("phone" | "tablet" | "desktop" | "laptop"); omitted or null when unknown
  "relay_supported": true, // optional; true when peer supports 0x03 STREAM_RELAY and relay_peers
  "relay_enabled": true, // optional; whether allow_peer_relay is currently enabled on sender
  "relayed_via": "relay-uuid", // optional; set by initiator on relayed connections so target preserves route info
  "prefer_this_route": true // optional; true when initiator is explicitly switching to a user-selected route
}
```
Upon receiving `hello`:
- Verify `hello.cert_fingerprint == tls_peer_cert_fingerprint` (if mismatch, send `error(code="KEY_MISMATCH")` and close).
- Check `PairedDeviceStore`:
  - If `device_id` is paired and stored `cert_fingerprint != tls_peer_cert_fingerprint`: immediately send `error(code="KEY_MISMATCH", message=...)`, emit `SecurityError`, and close connection.
  - If `device_id` is paired and fingerprint matches: transition peer state to `ConnectedAuthenticated`. When `relayed_via` is absent, update known address (`ip:hello.tcp_port`); when `relayed_via` is present, mark the active transport as `relay` and DO NOT record the relay's socket IP into `known_addresses`, `discovered_addrs`, or `tailscale_address`. In either case, record `tailscale_address` when the peer connected directly over Tailscale (`100.64.0.0/10` excluding `100.100.100.100`, or `fd7a:115c:a1e0::/48` excluding `fd7a:115c:a1e0::53`) or advertised a valid `hello.tailscale_ip`, persist advertised `capabilities` and `form_factor` (authoritative over unauthenticated discovery), reset reconnect backoff, send current battery state, and (when `relay_supported == true`) send `relay_peers`.
  - If `device_id` is not paired: transition peer state to `ConnectedUnpaired`.

2. `pair_request`:
```json
{
  "device_id": "uuid",
  "device_name": "Pixel 9",
  "device_type": "android",
  "cert_fingerprint": "<64-hex>",
  "verification_code": "1234-5678"
}
```
Server/receiver recomputes `verification_code` locally from `(local_fp, tls_peer_cert_fingerprint)` and checks equality. Emits `PairingRequested` to UI/CLI for explicit user approval.

3. `pair_response`:
```json
{
  "accepted": true,
  "reason": null
}
```
When `accepted == true`: both sides persist the peer in `PairedDeviceStore` and transition to `ConnectedAuthenticated`. When `accepted == false`: requester clears pending pairing and stays `ConnectedUnpaired` (or closes if idle).

4. `unpair`:
```json
{
  "reason": "user_removed"
}
```
Authenticated only. Receiver removes peer from `PairedDeviceStore`, emits `Unpaired`, and closes connection.

5. `ping` / `pong`:
```json
// ping
{ "seq": 42, "sent_at_ms": 1700000000000 }
// pong
{ "seq": 42, "echo_sent_at_ms": 1700000000000 }
```

6. `battery_status` (authenticated only):
```json
{
  "level": 84,          // 0..100 or null if unavailable
  "is_charging": true,
  "is_present": true
}
```

7. `file_offer` (authenticated only):
```json
{
  "transfer_id": "uuid",
  "items": [
    {
      "file_id": "uuid-or-0",
      "name": "photo.jpg",
      "size": 1048576,
      "mime_type": "image/jpeg"
    }
  ]
}
```

8. `file_accept` (authenticated only):
```json
{
  "transfer_id": "uuid",
  "accepted": true,
  "auth_token": "random-32-hex-token",
  "reason": null
}
```
If `accepted == true`, receiver generates a single-use or transfer-scoped `auth_token` and expects the sender to open one `0x02` File Data Stream per item in `items` to receiver's TCP port.

9. `file_progress` (authenticated only, optional advisory control status):
```json
{
  "transfer_id": "uuid",
  "file_id": "uuid-or-0",
  "bytes_transferred": 524288,
  "total_bytes": 1048576
}
```

10. `file_cancel` (authenticated only):
```json
{
  "transfer_id": "uuid",
  "reason": "cancelled_by_user"
}
```

11. `file_complete` (authenticated only):
```json
{
  "transfer_id": "uuid",
  "success": true,
  "error": null
}
```

12. `error`:
```json
{
  "code": "UNAUTHENTICATED", // UNAUTHENTICATED | KEY_MISMATCH | INVALID_STATE | PROTOCOL_ERROR | TRANSFER_FAILED
  "message": "Human-readable explanation"
}
```

13. `text_message` (authenticated only): a short text snippet sent to the peer. Fire-and-forget; there is no acknowledgement, read receipt, or delivery guarantee beyond the TLS stream.
```json
{
  "message_id": "uuid-v4",
  "text": "any UTF-8 text"   // 1..=16384 UTF-8 bytes
}
```
Receivers MUST drop (and MAY log) messages with empty `text` or `text` longer than `16384` UTF-8 bytes, without closing the connection. Senders MUST reject such text locally. The message timestamp is the envelope `ts` (receivers may record local receive time for display). Messages are not persisted on the wire; each side keeps its own recent history (in memory) and may surface a notification for incoming messages.

14. `sms_notification` (authenticated only, Android → Linux): mirrors an incoming SMS/MMS/RCS notification (and optional recent conversation context).
- `SmsTransport`: `"sms" | "mms" | "rcs" | "notification"`
- `SmsStyleSpan`: `{ "start": <u32 code-point index>, "end": <u32 code-point index>, "style": "bold" | "italic" | "underline" | "strikethrough" | "monospace" | "link", "url": <string|null> }`
- `SmsAttachmentInfo`: `{ "part_id": <string|null>, "mime_type": <string>, "file_name": <string|null>, "size_bytes": <u64|null>, "thumbnail_base64": <string|null> }`
```json
{
  "notification_key": "0|com.google.android.apps.messaging|...",
  "thread_key": "thread:42",
  "sender_name": "Alice",
  "sender_address": "+15551234567",
  "conversation_title": "Alice",
  "addresses": ["+15551234567"],
  "is_group": false,
  "body": "Hey, are you free?",
  "spans": [],
  "attachments": [],
  "timestamp_ms": 1700000000000,
  "transport": "rcs",
  "avatar_hash": "a1b2c3d4e5f60708",
  "avatar_png_base64": "<base64-or-null>",
  "can_reply": true,
  "reply_key": "rk-uuid-or-null",
  "is_outgoing": false,
  "silent": false,
  "recent_messages": []
}
```
`recent_messages` is an array of `SmsMessage` objects (`id`, `thread_key`, `sender_name`, `sender_address`, `is_outgoing`, `body`, `spans`, `attachments`, `timestamp_ms`, `transport`). `spans` offsets are always Unicode scalar (code-point) indices into `body`.

15. `sms_notification_dismissed` (authenticated only, bidirectional): notifies the peer that an SMS/RCS notification was dismissed.
```json
{
  "notification_key": "0|com.google.android.apps.messaging|...",
  "thread_key": "thread:42"
}
```

16. `sms_reply` (authenticated only, Linux → Android): dispatches a reply to a mirrored thread or notification.
```json
{
  "request_id": "uuid-v4",
  "thread_key": "thread:42",
  "reply_key": "rk-uuid-or-null",
  "addresses": ["+15551234567"],
  "body": "On my way!"
}
```
`body` MUST be non-empty (`1..=16384` UTF-8 bytes) and non-blank; invalid `sms_reply` payloads are rejected with `sms_reply_result(ok=false)` or dropped without closing the connection.

17. `sms_reply_result` (authenticated only, Android → Linux): reports the outcome of an `sms_reply`.
```json
{
  "request_id": "uuid-v4",
  "thread_key": "thread:42",
  "ok": true,
  "error": null,
  "transport": "rcs",
  "message": { ... }
}
```

18. `sms_conversations_request` (authenticated only, Linux → Android): requests conversation summaries and Android permission capabilities.
```json
{
  "request_id": "uuid-v4",
  "limit": 50
}
```

19. `sms_conversations_response` (authenticated only, Android → Linux):
```json
{
  "request_id": "uuid-v4",
  "conversations": [
    {
      "thread_key": "thread:42",
      "title": "Alice",
      "addresses": ["+15551234567"],
      "is_group": false,
      "last_message_preview": "Hey!",
      "last_timestamp_ms": 1700000000000,
      "unread_count": 1,
      "transport": "rcs",
      "avatar_hash": "a1b2c3d4e5f60708",
      "avatar_png_base64": null,
      "can_reply": true,
      "reply_key": "rk-uuid-or-null"
    }
  ],
  "has_sms_history_permission": true,
  "has_send_sms_permission": true,
  "has_notification_access": true
}
```

20. `sms_messages_request` (authenticated only, Linux → Android): requests messages for a conversation thread.
```json
{
  "request_id": "uuid-v4",
  "thread_key": "thread:42",
  "limit": 50,
  "before_ts_ms": null
}
```

21. `sms_messages_response` (authenticated only, Android → Linux):
```json
{
  "request_id": "uuid-v4",
  "thread_key": "thread:42",
  "messages": [ ... ],
  "has_more": false
}
```

22. `share_url` (authenticated only, bidirectional): shares an HTTP/HTTPS URL with the peer so the receiver can open it automatically in its default browser or surface a notification.
```json
{
  "share_id": "uuid-v4",
  "url": "https://example.com/article",
  "title": "Optional Page Title"
}
```
- `url` MUST be `1..=8192` UTF-8 bytes, use scheme `http` or `https` only (case-insensitive on input, normalized to lowercase `http://` or `https://`), contain a non-empty valid host and valid optional port (`1..=65535`), and contain no whitespace or ASCII control characters.
- `title` is optional (`null` or omitted); control characters are replaced with spaces, leading/trailing whitespace is trimmed (empty becomes `null`), and it is truncated to at most `256` characters.
- Fire-and-forget; senders MUST reject invalid URLs locally, and receivers MUST drop (and MAY log) invalid `share_url` payloads without closing the connection.

23. `capabilities_updated` (authenticated only, bidirectional): announces live changes to a peer's advertised capability set and/or form factor after connection establishment.
```json
{
  "capabilities": ["files", "messages", "share_url", "sms"],
  "form_factor": "tablet"
}
```
- Standard capability identifiers: `"files"`, `"messages"`, `"share_url"`, `"sms"`. Tokens are normalized to lowercase ASCII (`[a-z0-9_-]`, max 32 chars, max 32 entries, sorted and deduplicated).
- `form_factor` is optional (`"phone" | "tablet" | "desktop" | "laptop"`); unknown string values are normalized to `null`/omitted for forward compatibility.
- Senders MUST only emit `capabilities_updated` on active connections where the peer's `hello` included a non-null `capabilities` list, so older peers without `capabilities_updated` support do not drop the connection on an unknown message type.
- When `capabilities` is absent/null on a peer (legacy peer), UI clients treat `device_type == "android"` as SMS-capable; once explicit `capabilities` are received (even `[]`), `"sms"` membership governs SMS UI visibility.

24. `relay_peers` (authenticated only, bidirectional): advertises whether the sender currently allows peer relaying and which other paired devices are directly connected and reachable through it.
```json
{
  "relay_enabled": true,
  "device_ids": ["peer-uuid-1", "peer-uuid-2"]
}
```
- Senders MUST only emit `relay_peers` on authenticated connections where the peer's `hello` set `relay_supported: true`, so legacy peers never drop the connection on an unknown message type.
- `device_ids` only includes other paired devices with an active **direct** (LAN or Tailscale) authenticated connection, excluding the recipient and sender.

### Strict Auth Gate
On a connection in `ConnectedUnpaired` state, ONLY `hello`, `pair_request`, `pair_response`, `ping`, `pong`, and `error` are permitted.
Receiving ANY other message (`unpair`, `battery_status`, `file_offer`, `file_accept`, `file_progress`, `file_cancel`, `file_complete`, `text_message`, `share_url`, `capabilities_updated`, `relay_peers`, `sms_*`, etc.) on an unpaired connection MUST reply with `error(code="UNAUTHENTICATED")` and MUST NOT execute the action.

### Simultaneous-Connect & Transport-Rank Tie-Breaker
If Peer A and Peer B open control connections to each other simultaneously:
- Both exchange `hello` and learn each other's `device_id`.
- For authenticated paired peers, if the incoming `hello` sets `prefer_this_route: true`, the incoming connection supersedes the existing connection so explicit user route switching succeeds immediately.
- Otherwise compare transport priority rank (`lan` = `0` < `tailscale` = `1` < `relay` = `2`), unless the peer's local `preferred_access_method_id` pins the existing route:
  - A strictly lower-rank (better) transport supersedes a higher-rank transport.
  - A strictly higher-rank (worse) transport yields to a healthy lower-rank transport (triggering a probe if the existing socket is not already being probed).
- On equal transport rank, compare `local_device_id` vs `remote_device_id` lexicographically:
  - The peer with the **smaller** `device_id` keeps its **outbound** connection and closes the duplicate inbound connection once `hello` completes.
  - The peer with the **larger** `device_id` keeps the **inbound** connection and closes its own outbound connection.

---

## 4. File Data Stream (`0x02`)

1. Sender connects via mTLS to receiver's TCP port and sends `0x02`.
2. Sender writes length-prefixed JSON `DataStreamHeader`:
```json
{
  "version": 1,
  "transfer_id": "uuid",
  "file_id": "file-0",
  "auth_token": "random-32-hex-token"
}
```
3. Receiver verifies:
   - TLS peer `cert_fingerprint` belongs to the paired device that owns `transfer_id`.
   - `transfer_id` exists in active accepted transfers and `auth_token` matches.
   - `file_id` belongs to `transfer_id` and has not already completed.
   If validation fails, receiver writes `DataStreamAck { ok: false, saved_path: null, error: "..." }` and closes the stream.
4. Sender reads the source file in 64 KiB chunks (`65536` bytes), updating incremental SHA-256, and writes each chunk as:
   `[4-byte BE u32: chunk_len][chunk_len bytes]`
5. After EOF, sender writes end-of-stream marker `[0x00, 0x00, 0x00, 0x00]` (`chunk_len == 0`).
6. Sender writes length-prefixed JSON `DataStreamFooter`:
```json
{
  "sha256": "<64-hex>",
  "total_bytes": 1048576
}
```
7. Receiver writes data to a sanitized temporary file `<filename>.armada.part` while computing SHA-256 and counting bytes. On EOF + footer:
   - Verify `received_bytes == footer.total_bytes` and `received_bytes == offered_item.size` and `computed_sha256 == footer.sha256`.
   - Sync & atomically move/rename `<filename>.armada.part` to a collision-free final path (`name.ext`, or `name (1).ext`, ...).
   - Send length-prefixed JSON `DataStreamAck`:
```json
{
  "ok": true,
  "saved_path": "/path/to/saved/file",
  "error": null
}
```
8. On cancellation or stream interruption, receiver deletes the `.armada.part` temporary file immediately.

---

## 5. Discovery

### Primary: mDNS / DNS-SD
- Service type: `_armada._tcp` (Avahi) / `_armada._tcp.` (Android NsdManager).
- Instance name: `armada-<first-8-chars-of-device_id>`.
- Port: `<tcp_port>`.
- TXT records:
  - `v=1`
  - `id=<device_id>`
  - `name=<device_name>`
  - `type=<linux|android>`
  - `fp=<first-16-hex-of-cert_fingerprint>`
  - `caps=<csv-capabilities>` (optional; always emitted with key `caps=` by capability-aware peers, even when empty, so key presence distinguishes explicit capabilities from legacy peers)
  - `form=<phone|tablet|desktop|laptop>` (optional)

### Secondary: UDP Discovery
- Socket bound to `0.0.0.0:<udp_port>` (`SO_REUSEADDR` + `SO_BROADCAST`).
- Broadcast packet (UTF-8 JSON):
```json
{
  "magic": "ARMADA_DISC",
  "v": 1,
  "kind": "announce", // "announce" | "probe" | "response"
  "device_id": "uuid",
  "device_name": "fedora-laptop",
  "device_type": "linux",
  "tcp_port": 51716,
  "reply_port": 51717,
  "fp_prefix": "<first-16-hex>",
  "capabilities": ["files", "messages", "share_url"],
  "form_factor": "laptop"
}
```
- Sent every `20s` (configurable) to `255.255.255.255:<udp_port>`, every non-loopback IPv4 interface directed broadcast address, plus any configured unicast targets (for loopback/test environments).
- Upon receiving `"announce"` or `"probe"` from another `device_id`, send a unicast `"response"` packet to `(sender_ip, packet.reply_port)` (rate-limited to at most once per 2s per `(sender_ip, device_id)`).

### Tertiary: Tailscale Unicast UDP Probing (Optional)
- Enabled by default (`enable_tailscale = true`) when a local Tailscale tunnel/interface is active; can be toggled at runtime in settings or disabled with `--no-tailscale`.
- Discovery uses the same v1 `UdpDiscoveryPacket` (`ARMADA_DISC`) unchanged so older or unmodified daemons on tailnet peers respond seamlessly:
  - **Linux**: queries Tailscale `localapi` (`/run/tailscale/tailscaled.sock`, falling back to `tailscale status --json` and `tailscale0` interface inspection) to obtain `Self` IP, MagicDNS suffix, and online peer IPs.
  - **Android**: inspects active VPN `ConnectivityManager` `LinkProperties` (`TRANSPORT_VPN` with `100.64.0.0/10` / `fd7a:115c:a1e0::/48` address, `100.100.100.100` DNS, and `/32` peer routes) plus stored paired `tailscale_address` entries.
- Sends unicast `probe` packets to online tailnet peer IPs on port `51717` (`DEFAULT_UDP_PORT`) every `30s` (or on network/Tailscale state transitions) and tags responses from Tailscale peers with `source: "tailscale"`.
- Transport priority and auto-upgrade:
  - Default **Auto** mode orders candidates: discovered LAN -> enabled saved `lan` -> enabled saved `custom` (non-Tailscale) -> remembered LAN -> discovered Tailscale -> enabled saved `tailscale` (when Tailscale is available) -> remembered/stored Tailscale -> enabled saved `relay` / auto-advertised `relay_peers` -> fallback saved `tailscale`.
  - Each paired device may persist custom `access_methods` (`lan`, `tailscale`, `custom`, `relay`), per-route enable flags, automatic toggles (`allow_auto_lan`, `allow_auto_tailscale`, `allow_auto_relay`), and an optional `preferred_access_method_id` (`auto:lan`, `auto:tailscale`, `relay:<device_id>`, or a saved method ID). A pinned default is tried first (falling back to other enabled routes if unreachable) and suppresses unwanted auto-upgrade.
  - In Auto mode, `relay` automatically upgrades to `tailscale` or `lan`, and `tailscale` automatically upgrades to `lan`, when a higher-priority route is discovered (or on `on_network_changed()` probing remembered/saved LAN addresses), with a `15s` cooldown and deferred while an active file transfer is running.

---

## 6. Connection State Machine & Reconnection

Per peer state:
- `Disconnected`
- `Connecting`
- `ConnectedUnpaired`
- `ConnectedAuthenticated`
- `Reconnecting`

Rules:
1. **Remembered-Address-First**: Persist up to 5 MRU `SocketAddr`s (`ip:port`) per paired device. On startup or disconnect of a paired device, immediately transition to `Reconnecting` and attempt known addresses in MRU order (with 3s connect timeout) before waiting on discovery.
2. **Exponential Backoff**: `delay = min(max_backoff, base_backoff * 2^attempt)` + small jitter (default `base_backoff = 1s`, `max_backoff = 30s`; configurable for tests).
3. **Immediate Backoff Reset**: Receiving a `DiscoveryEvent::Found` (updating `known_addresses` if port/IP changed) or `on_network_changed()` wakes the reconnect loop and resets attempt counter to `0`.
4. **Heartbeat / Stale Connection Detection**:
   - Send `ping` every `heartbeat_interval` (default `10s`, configurable).
   - If no `pong` or inbound traffic is observed for `3 * heartbeat_interval`, close the socket as stale and transition paired peers to `Reconnecting`.
   - `on_network_changed()` triggers an immediate probe `ping` on all active connections with a `2.5s` (or `min(2.5s, 2 * heartbeat_interval)`) deadline so half-open sockets after Wi-Fi/sleep transitions are evicted immediately.
