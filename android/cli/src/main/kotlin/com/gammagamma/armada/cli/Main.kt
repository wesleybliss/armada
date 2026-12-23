package com.gammagamma.armada.cli

import com.gammagamma.armada.battery.StaticBatteryProvider
import com.gammagamma.armada.crypto.FileIdentityStore
import com.gammagamma.armada.discovery.NoopMdnsProvider
import com.gammagamma.armada.manager.ArmadaConfig
import com.gammagamma.armada.manager.ArmadaEvent
import com.gammagamma.armada.manager.ArmadaManager
import com.gammagamma.armada.manager.LocalInfo
import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.BatteryState
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.protocol.SmsMessage
import com.gammagamma.armada.protocol.SmsNotificationPayload
import com.gammagamma.armada.protocol.SmsReplyResultPayload
import com.gammagamma.armada.protocol.SmsStyleKind
import com.gammagamma.armada.protocol.SmsStyleSpan
import com.gammagamma.armada.protocol.SmsTransport
import com.gammagamma.armada.protocol.defaultCapabilitiesFor
import com.gammagamma.armada.protocol.normalizeCapabilities
import com.gammagamma.armada.store.AccessMethod
import com.gammagamma.armada.store.AccessMethodKind
import com.gammagamma.armada.store.AtomicFilePairedDeviceStore
import com.gammagamma.armada.tailscale.JvmTailscaleProvider
import com.gammagamma.armada.tailscale.NoopTailscaleProvider
import com.gammagamma.armada.tailscale.StaticTailscaleProvider
import com.gammagamma.armada.tailscale.TailscaleProvider
import com.gammagamma.armada.tailscale.TailscaleSnapshot
import com.gammagamma.armada.tailscale.parseNumericIp
import com.gammagamma.armada.transfer.DirectoryFileOutputSink
import com.gammagamma.armada.transfer.LocalFileInputSource
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.io.PrintStream
import java.util.Locale
import kotlin.system.exitProcess

internal data class CliOptions(
    val dataDir: String = "./armada-data",
    val downloadDir: String? = null,
    val name: String = "armada-android",
    val port: Int = ProtocolConstants.DEFAULT_TCP_PORT,
    val udpPort: Int = ProtocolConstants.DEFAULT_UDP_PORT,
    val noUdp: Boolean = false,
    val udpTargets: List<HostPort> = emptyList(),
    val noMdns: Boolean = false,
    val noTailscale: Boolean = false,
    val noRelay: Boolean = false,
    val tailscalePeers: List<HostPort> = emptyList(),
    val tailscaleSelfIp: String? = null,
    val heartbeatMs: Long = 10_000L,
    val backoffMs: Long = 1_000L,
    val json: Boolean = false,
    val capabilities: List<String> = defaultCapabilitiesFor(DeviceType.ANDROID),
    val formFactor: FormFactor? = null,
) {
    fun resolvedDownloadDir(): File {
        val base = File(dataDir)
        return if (downloadDir != null) File(downloadDir) else File(base, "downloads")
    }

    fun toArmadaConfig(): ArmadaConfig = ArmadaConfig(
        deviceName = name,
        deviceType = DeviceType.ANDROID,
        capabilities = capabilities,
        formFactor = formFactor,
        tcpPort = port,
        udpPort = udpPort,
        enableUdp = !noUdp,
        udpUnicastTargets = udpTargets,
        heartbeatIntervalMs = heartbeatMs,
        baseBackoffMs = backoffMs,
        maxBackoffMs = minOf(30_000L, maxOf(2_000L, backoffMs * 16L)),
        enableTailscale = !noTailscale,
        allowPeerRelay = !noRelay,
    )
}

internal sealed interface ParseResult {
    data object Help : ParseResult
    data class Success(val options: CliOptions) : ParseResult
    data class Error(val message: String) : ParseResult
}

internal fun parseArgs(args: Array<String>): ParseResult {
    var dataDir = "./armada-data"
    var downloadDir: String? = null
    var name = "armada-android"
    var port = ProtocolConstants.DEFAULT_TCP_PORT
    var udpPort = ProtocolConstants.DEFAULT_UDP_PORT
    var noUdp = false
    val udpTargets = mutableListOf<HostPort>()
    var noMdns = false
    var noTailscale = false
    var noRelay = false
    val tailscalePeers = mutableListOf<HostPort>()
    var tailscaleSelfIp: String? = null
    var heartbeatMs = 10_000L
    var backoffMs = 1_000L
    var json = false
    var capabilities = defaultCapabilitiesFor(DeviceType.ANDROID)
    var formFactor: FormFactor? = null

    var i = 0
    while (i < args.size) {
        val raw = args[i]
        val eqIdx = raw.indexOf('=')
        val flag = if (eqIdx >= 0) raw.substring(0, eqIdx) else raw
        val inlineVal = if (eqIdx >= 0) raw.substring(eqIdx + 1) else null

        fun requireValue(): String {
            if (inlineVal != null) return inlineVal
            if (i + 1 >= args.size) {
                throw IllegalArgumentException("missing value for $flag")
            }
            i += 1
            return args[i]
        }

        try {
            when (flag) {
                "-h", "--help" -> return ParseResult.Help
                "--no-udp" -> {
                    if (inlineVal != null) throw IllegalArgumentException("$flag does not take a value")
                    noUdp = true
                }
                "--no-mdns" -> {
                    if (inlineVal != null) throw IllegalArgumentException("$flag does not take a value")
                    noMdns = true
                }
                "--no-tailscale" -> {
                    if (inlineVal != null) throw IllegalArgumentException("$flag does not take a value")
                    noTailscale = true
                }
                "--no-relay" -> {
                    if (inlineVal != null) throw IllegalArgumentException("$flag does not take a value")
                    noRelay = true
                }
                "--tailscale-peer" -> {
                    val v = requireValue()
                    val hp = HostPort.parseWithDefaultPort(v, ProtocolConstants.DEFAULT_UDP_PORT)
                    if (parseNumericIp(hp.host) == null) {
                        throw IllegalArgumentException("invalid --tailscale-peer '$v': expected <ip> or <ip:port>")
                    }
                    tailscalePeers.add(hp)
                }
                "--tailscale-self-ip" -> {
                    val v = requireValue()
                    val ip = parseNumericIp(v)
                        ?: throw IllegalArgumentException("invalid IP for --tailscale-self-ip: '$v'")
                    tailscaleSelfIp = (ip.hostAddress ?: v).substringBefore('%')
                }
                "--json" -> {
                    if (inlineVal != null) throw IllegalArgumentException("$flag does not take a value")
                    json = true
                }
                "--capabilities" -> {
                    val v = requireValue().trim()
                    capabilities = if (v.isEmpty() || v.equals("none", ignoreCase = true)) {
                        emptyList()
                    } else {
                        normalizeCapabilities(v.split(','))
                    }
                }
                "--form-factor" -> {
                    val v = requireValue()
                    formFactor = FormFactor.fromWire(v)
                        ?: throw IllegalArgumentException("invalid --form-factor '$v': expected phone|tablet|desktop|laptop")
                }
                "--data-dir" -> dataDir = requireValue()
                "--download-dir" -> downloadDir = requireValue()
                "--name" -> name = requireValue()
                "--port" -> {
                    val v = requireValue().toIntOrNull()
                        ?: throw IllegalArgumentException("invalid integer for --port")
                    if (v !in 0..65535) throw IllegalArgumentException("--port must be in 0..65535")
                    port = v
                }
                "--udp-port" -> {
                    val v = requireValue().toIntOrNull()
                        ?: throw IllegalArgumentException("invalid integer for --udp-port")
                    if (v !in 0..65535) throw IllegalArgumentException("--udp-port must be in 0..65535")
                    udpPort = v
                }
                "--udp-target" -> {
                    udpTargets.add(HostPort.parse(requireValue()))
                }
                "--heartbeat-ms" -> {
                    val v = requireValue().toLongOrNull()
                        ?: throw IllegalArgumentException("invalid long for --heartbeat-ms")
                    if (v <= 0L) throw IllegalArgumentException("--heartbeat-ms must be > 0")
                    heartbeatMs = v
                }
                "--backoff-ms" -> {
                    val v = requireValue().toLongOrNull()
                        ?: throw IllegalArgumentException("invalid long for --backoff-ms")
                    if (v <= 0L) throw IllegalArgumentException("--backoff-ms must be > 0")
                    backoffMs = v
                }
                else -> return ParseResult.Error("unknown option: $raw")
            }
        } catch (e: IllegalArgumentException) {
            return ParseResult.Error(e.message ?: "invalid argument: $raw")
        }
        i += 1
    }

    return ParseResult.Success(
        CliOptions(
            dataDir = dataDir,
            downloadDir = downloadDir,
            name = name,
            port = port,
            udpPort = udpPort,
            noUdp = noUdp,
            udpTargets = udpTargets.toList(),
            noMdns = noMdns,
            noTailscale = noTailscale,
            noRelay = noRelay,
            tailscalePeers = tailscalePeers.toList(),
            tailscaleSelfIp = tailscaleSelfIp,
            heartbeatMs = heartbeatMs,
            backoffMs = backoffMs,
            json = json,
            capabilities = capabilities,
            formFactor = formFactor,
        ),
    )
}

internal fun usageText(): String = buildString {
    appendLine("Usage: cli [OPTIONS]")
    appendLine()
    appendLine("Options:")
    appendLine("  --data-dir <path>            Data directory (default: ./armada-data)")
    appendLine("  --download-dir <path>        Download directory (default: <data-dir>/downloads)")
    appendLine("  --name <string>              Device name (default: armada-android)")
    appendLine("  --port <int>                 TCP listen port, 0 = ephemeral (default: 51716)")
    appendLine("  --udp-port <int>             UDP discovery port, 0 = ephemeral (default: 51717)")
    appendLine("  --no-udp                     Disable UDP discovery")
    appendLine("  --udp-target <host:port>     Unicast UDP discovery target (repeatable)")
    appendLine("  --no-mdns                    Disable mDNS discovery (CLI parity no-op)")
    appendLine("  --no-tailscale               Disable Tailscale discovery and fallback")
    appendLine("  --no-relay                   Disable peer relay forwarding")
    appendLine("  --tailscale-peer <ip[:port]> Explicit Tailscale UDP probe target (repeatable)")
    appendLine("  --tailscale-self-ip <ip>     Override advertised Tailscale self IP")
    appendLine("  --heartbeat-ms <long>        Heartbeat interval in ms (default: 10000)")
    appendLine("  --backoff-ms <long>       Base reconnect backoff in ms (default: 1000)")
    appendLine("  --json                    Emit compact JSON-Lines events/results to stdout")
    appendLine("  --capabilities <csv|none> Comma-separated advertised capabilities")
    appendLine("  --form-factor <kind>      Advertised form factor (phone|tablet|desktop|laptop)")
    appendLine("  -h, --help                Show this help message and exit")
}

internal class OutputEmitter(
    private val jsonMode: Boolean,
    private val out: PrintStream = System.out,
    private val err: PrintStream = System.err,
) {
    private val lock = Any()

    fun emitJson(obj: JsonObject) {
        val line = ArmadaJson.encodeToString(JsonObject.serializer(), obj)
        synchronized(lock) {
            out.println(line)
            out.flush()
        }
    }

    fun emitHuman(line: String) {
        synchronized(lock) {
            out.println(line)
            out.flush()
        }
    }

    fun emitError(line: String) {
        synchronized(lock) {
            err.println(line)
            err.flush()
        }
    }

    fun emitStarted(info: LocalInfo) {
        if (jsonMode) {
            emitJson(startedJson(info))
        } else {
            emitHuman(
                "started device_id=${info.deviceId} name=${info.deviceName} " +
                    "tcp=${info.tcpPort} udp=${info.udpPort} fp=${info.certFingerprint}",
            )
        }
    }

    fun emitEvent(event: ArmadaEvent) {
        if (jsonMode) {
            emitJson(eventToJson(event))
        } else {
            emitHuman(formatEventHuman(event))
        }
    }

    fun emitCommandResult(cmd: String, ok: Boolean, data: JsonElement, error: String?) {
        if (jsonMode) {
            emitJson(commandResultJson(cmd, ok, data, error))
        } else if (ok) {
            if (data === JsonNull) {
                emitHuman("$cmd: ok")
            } else {
                emitHuman("$cmd: ${ArmadaJson.encodeToString(JsonElement.serializer(), data)}")
            }
        } else {
            emitError("$cmd error: ${error ?: "unknown error"}")
        }
    }
}

internal fun startedJson(info: LocalInfo): JsonObject = buildJsonObject {
    put("event", "started")
    put("device_id", info.deviceId)
    put("device_name", info.deviceName)
    put("device_type", ArmadaJson.encodeToJsonElement(info.deviceType))
    put("capabilities", ArmadaJson.encodeToJsonElement(info.capabilities))
    put("form_factor", ArmadaJson.encodeToJsonElement(info.formFactor))
    put("tcp_port", info.tcpPort)
    put("udp_port", info.udpPort)
    put("cert_fingerprint", info.certFingerprint)
    put("tailscale", ArmadaJson.encodeToJsonElement(info.tailscale))
    put("allow_peer_relay", info.allowPeerRelay)
    put("active_relay_count", info.activeRelayCount)
}

internal fun commandResultJson(
    cmd: String,
    ok: Boolean,
    data: JsonElement,
    error: String?,
): JsonObject = buildJsonObject {
    put("event", "command_result")
    put("cmd", cmd)
    put("ok", ok)
    put("data", data)
    put("error", error)
}

internal fun eventToJson(event: ArmadaEvent): JsonObject = when (event) {
    is ArmadaEvent.DiscoveryFound -> buildJsonObject {
        put("event", "discovered")
        put("device_id", event.deviceId)
        put("device_name", event.deviceName)
        put("device_type", ArmadaJson.encodeToJsonElement(event.deviceType))
        put("addr", event.addr.toString())
        put("source", ArmadaJson.encodeToJsonElement(event.source))
        put("capabilities", ArmadaJson.encodeToJsonElement(event.capabilities))
        put("form_factor", ArmadaJson.encodeToJsonElement(event.formFactor))
    }
    is ArmadaEvent.DiscoveryLost -> buildJsonObject {
        put("event", "discovery_lost")
        put("device_id", event.deviceId)
        put("source", ArmadaJson.encodeToJsonElement(event.source))
    }
    is ArmadaEvent.PeerStateChanged -> buildJsonObject {
        put("event", "state_changed")
        put("device_id", event.deviceId)
        put("state", ArmadaJson.encodeToJsonElement(event.state))
    }
    is ArmadaEvent.PairingRequested -> buildJsonObject {
        put("event", "pairing_requested")
        put("device_id", event.deviceId)
        put("device_name", event.deviceName)
        put("device_type", ArmadaJson.encodeToJsonElement(event.deviceType))
        put("form_factor", ArmadaJson.encodeToJsonElement(event.formFactor))
        put("verification_code", event.verificationCode)
        put("cert_fingerprint", event.certFingerprint)
    }
    is ArmadaEvent.Paired -> buildJsonObject {
        put("event", "paired")
        put("device_id", event.deviceId)
        put("device_name", event.deviceName)
        put("device_type", ArmadaJson.encodeToJsonElement(event.deviceType))
        put("cert_fingerprint", event.certFingerprint)
    }
    is ArmadaEvent.PairingRejected -> buildJsonObject {
        put("event", "pairing_rejected")
        put("device_id", event.deviceId)
        put("reason", event.reason)
    }
    is ArmadaEvent.Unpaired -> buildJsonObject {
        put("event", "unpaired")
        put("device_id", event.deviceId)
        put("reason", event.reason)
    }
    is ArmadaEvent.SecurityError -> buildJsonObject {
        put("event", "security_error")
        put("device_id", event.deviceId)
        put("code", event.code)
        put("message", event.message)
    }
    is ArmadaEvent.BatteryUpdated -> buildJsonObject {
        put("event", "battery_updated")
        put("device_id", event.deviceId)
        put("level", event.battery.level)
        put("is_charging", event.battery.isCharging)
        put("is_present", event.battery.isPresent)
    }
    is ArmadaEvent.TransferOffered -> buildJsonObject {
        put("event", "transfer_started")
        put("transfer_id", event.transfer.transferId)
        put("device_id", event.transfer.peerId)
        put("direction", ArmadaJson.encodeToJsonElement(event.transfer.direction))
        put("total_bytes", event.transfer.totalBytes)
        putJsonArray("files") {
            event.transfer.items.forEach { add(it.name) }
        }
    }
    is ArmadaEvent.TransferProgress -> buildJsonObject {
        put("event", "transfer_progress")
        put("transfer_id", event.transfer.transferId)
        put("bytes_transferred", event.transfer.bytesTransferred)
        put("total_bytes", event.transfer.totalBytes)
    }
    is ArmadaEvent.TransferCompleted -> buildJsonObject {
        put("event", "transfer_completed")
        put("transfer_id", event.transfer.transferId)
        putJsonArray("saved_paths") {
            event.transfer.items.mapNotNull { it.localPath }.forEach { add(it) }
        }
    }
    is ArmadaEvent.TransferCancelled -> buildJsonObject {
        put("event", "transfer_cancelled")
        put("transfer_id", event.transfer.transferId)
        put("reason", event.transfer.error)
    }
    is ArmadaEvent.TransferFailed -> buildJsonObject {
        put("event", "transfer_failed")
        put("transfer_id", event.transfer.transferId)
        put("error", event.transfer.error)
    }
    is ArmadaEvent.MessageReceived -> buildJsonObject {
        put("event", "message_received")
        put("message", ArmadaJson.encodeToJsonElement(event.message))
    }
    is ArmadaEvent.MessageSent -> buildJsonObject {
        put("event", "message_sent")
        put("message", ArmadaJson.encodeToJsonElement(event.message))
    }
    is ArmadaEvent.UrlShared -> buildJsonObject {
        put("event", "url_shared")
        put("share", ArmadaJson.encodeToJsonElement(event.share))
    }
    is ArmadaEvent.UrlSent -> buildJsonObject {
        put("event", "url_sent")
        put("share", ArmadaJson.encodeToJsonElement(event.share))
    }
    is ArmadaEvent.SmsNotificationReceived -> buildJsonObject {
        put("event", "sms_notification_received")
        put("device_id", event.deviceId)
        put("notification", ArmadaJson.encodeToJsonElement(event.notification))
    }
    is ArmadaEvent.SmsNotificationDismissed -> buildJsonObject {
        put("event", "sms_notification_dismissed")
        put("device_id", event.deviceId)
        put("dismissed", ArmadaJson.encodeToJsonElement(event.dismissed))
    }
    is ArmadaEvent.SmsReplyRequested -> buildJsonObject {
        put("event", "sms_reply_requested")
        put("device_id", event.deviceId)
        put("request", ArmadaJson.encodeToJsonElement(event.request))
    }
    is ArmadaEvent.SmsReplyResult -> buildJsonObject {
        put("event", "sms_reply_result")
        put("device_id", event.deviceId)
        put("result", ArmadaJson.encodeToJsonElement(event.result))
    }
    is ArmadaEvent.SmsConversationsRequested -> buildJsonObject {
        put("event", "sms_conversations_requested")
        put("device_id", event.deviceId)
        put("request", ArmadaJson.encodeToJsonElement(event.request))
    }
    is ArmadaEvent.SmsConversationsReceived -> buildJsonObject {
        put("event", "sms_conversations_received")
        put("device_id", event.deviceId)
        put("response", ArmadaJson.encodeToJsonElement(event.response))
    }
    is ArmadaEvent.SmsMessagesRequested -> buildJsonObject {
        put("event", "sms_messages_requested")
        put("device_id", event.deviceId)
        put("request", ArmadaJson.encodeToJsonElement(event.request))
    }
    is ArmadaEvent.SmsMessagesReceived -> buildJsonObject {
        put("event", "sms_messages_received")
        put("device_id", event.deviceId)
        put("response", ArmadaJson.encodeToJsonElement(event.response))
    }
    is ArmadaEvent.TailscaleStatusChanged -> buildJsonObject {
        put("event", "tailscale_status_changed")
        put("status", ArmadaJson.encodeToJsonElement(event.status))
    }
    is ArmadaEvent.CapabilitiesUpdated -> buildJsonObject {
        put("event", "capabilities_updated")
        put("device_id", event.deviceId)
        put("capabilities", ArmadaJson.encodeToJsonElement(event.capabilities))
        put("form_factor", ArmadaJson.encodeToJsonElement(event.formFactor))
    }
    is ArmadaEvent.PeerAccessUpdated -> buildJsonObject {
        put("event", "peer_access_updated")
        put("device_id", event.deviceId)
    }
    is ArmadaEvent.RelayStatusChanged -> buildJsonObject {
        put("event", "relay_status_changed")
        put("allow_peer_relay", event.allowPeerRelay)
        put("active_tunnels", event.activeTunnels)
    }
}

private fun formatEventHuman(event: ArmadaEvent): String = when (event) {
    is ArmadaEvent.DiscoveryFound ->
        "event discovered device_id=${event.deviceId} name=${event.deviceName} addr=${event.addr} source=${event.source}"
    is ArmadaEvent.DiscoveryLost ->
        "event discovery_lost device_id=${event.deviceId} source=${event.source}"
    is ArmadaEvent.PeerStateChanged ->
        "event state_changed device_id=${event.deviceId} state=${event.state}"
    is ArmadaEvent.PairingRequested ->
        "event pairing_requested device_id=${event.deviceId} name=${event.deviceName} code=${event.verificationCode}"
    is ArmadaEvent.Paired ->
        "event paired device_id=${event.deviceId} name=${event.deviceName}"
    is ArmadaEvent.PairingRejected ->
        "event pairing_rejected device_id=${event.deviceId} reason=${event.reason}"
    is ArmadaEvent.Unpaired ->
        "event unpaired device_id=${event.deviceId} reason=${event.reason}"
    is ArmadaEvent.SecurityError ->
        "event security_error device_id=${event.deviceId} code=${event.code} message=${event.message}"
    is ArmadaEvent.BatteryUpdated ->
        "event battery_updated device_id=${event.deviceId} level=${event.battery.level} charging=${event.battery.isCharging} present=${event.battery.isPresent}"
    is ArmadaEvent.TransferOffered ->
        "event transfer_started transfer_id=${event.transfer.transferId} device_id=${event.transfer.peerId} direction=${event.transfer.direction} bytes=${event.transfer.totalBytes}"
    is ArmadaEvent.TransferProgress ->
        "event transfer_progress transfer_id=${event.transfer.transferId} bytes=${event.transfer.bytesTransferred}/${event.transfer.totalBytes}"
    is ArmadaEvent.TransferCompleted ->
        "event transfer_completed transfer_id=${event.transfer.transferId} saved=${event.transfer.items.mapNotNull { it.localPath }}"
    is ArmadaEvent.TransferCancelled ->
        "event transfer_cancelled transfer_id=${event.transfer.transferId} reason=${event.transfer.error}"
    is ArmadaEvent.TransferFailed ->
        "event transfer_failed transfer_id=${event.transfer.transferId} error=${event.transfer.error}"
    is ArmadaEvent.MessageReceived ->
        "event message_received device_id=${event.message.deviceId} id=${event.message.id} text=${event.message.text}"
    is ArmadaEvent.MessageSent ->
        "event message_sent device_id=${event.message.deviceId} id=${event.message.id} text=${event.message.text}"
    is ArmadaEvent.UrlShared ->
        "event url_shared device_id=${event.share.deviceId} id=${event.share.shareId} url=${event.share.url} title=${event.share.title}"
    is ArmadaEvent.UrlSent ->
        "event url_sent device_id=${event.share.deviceId} id=${event.share.shareId} url=${event.share.url} title=${event.share.title}"
    is ArmadaEvent.SmsNotificationReceived ->
        "event sms_notification_received device_id=${event.deviceId} thread=${event.notification.threadKey} sender=${event.notification.senderName}"
    is ArmadaEvent.SmsNotificationDismissed ->
        "event sms_notification_dismissed device_id=${event.deviceId} key=${event.dismissed.notificationKey}"
    is ArmadaEvent.SmsReplyRequested ->
        "event sms_reply_requested device_id=${event.deviceId} req=${event.request.requestId} thread=${event.request.threadKey}"
    is ArmadaEvent.SmsReplyResult ->
        "event sms_reply_result device_id=${event.deviceId} req=${event.result.requestId} ok=${event.result.ok}"
    is ArmadaEvent.SmsConversationsRequested ->
        "event sms_conversations_requested device_id=${event.deviceId} req=${event.request.requestId}"
    is ArmadaEvent.SmsConversationsReceived ->
        "event sms_conversations_received device_id=${event.deviceId} count=${event.response.conversations.size}"
    is ArmadaEvent.SmsMessagesRequested ->
        "event sms_messages_requested device_id=${event.deviceId} thread=${event.request.threadKey}"
    is ArmadaEvent.SmsMessagesReceived ->
        "event sms_messages_received device_id=${event.deviceId} thread=${event.response.threadKey} count=${event.response.messages.size}"
    is ArmadaEvent.TailscaleStatusChanged ->
        "event tailscale_status_changed enabled=${event.status.enabled} available=${event.status.available} self_ip=${event.status.selfIp} peers=${event.status.onlinePeerCount}"
    is ArmadaEvent.CapabilitiesUpdated ->
        "event capabilities_updated device_id=${event.deviceId} caps=${event.capabilities} form=${event.formFactor}"
    is ArmadaEvent.PeerAccessUpdated ->
        "event peer_access_updated device_id=${event.deviceId}"
    is ArmadaEvent.RelayStatusChanged ->
        "event relay_status_changed allow_peer_relay=${event.allowPeerRelay} active_tunnels=${event.activeTunnels}"
}

internal fun tokenizeCommand(line: String): List<String> {
    val tokens = mutableListOf<String>()
    val cur = StringBuilder()
    var quote: Char? = null
    var hasToken = false

    for (ch in line) {
        when {
            quote != null -> {
                if (ch == quote) {
                    quote = null
                } else {
                    cur.append(ch)
                }
            }
            ch == '"' || ch == '\'' -> {
                quote = ch
                hasToken = true
            }
            ch.isWhitespace() -> {
                if (hasToken) {
                    tokens.add(cur.toString())
                    cur.setLength(0)
                    hasToken = false
                }
            }
            else -> {
                cur.append(ch)
                hasToken = true
            }
        }
    }
    if (quote != null) {
        throw IllegalArgumentException("unterminated quote in command")
    }
    if (hasToken) {
        tokens.add(cur.toString())
    }
    return tokens
}

internal suspend fun executeCommand(
    line: String,
    manager: ArmadaManager,
    emitter: OutputEmitter,
): Boolean {
    val tokens = try {
        tokenizeCommand(line)
    } catch (e: IllegalArgumentException) {
        val rawVerb = line.trim().split(Regex("\\s+"), limit = 2).firstOrNull().orEmpty()
        emitter.emitCommandResult(rawVerb, ok = false, data = JsonNull, error = e.message)
        return true
    }
    if (tokens.isEmpty()) return true

    val cmd = tokens[0]
    val args = tokens.drop(1)

    if (cmd == "quit") {
        if (args.isNotEmpty()) {
            emitter.emitCommandResult(cmd, ok = false, data = JsonNull, error = "usage: quit")
            return true
        }
        emitter.emitCommandResult(cmd, ok = true, data = JsonNull, error = null)
        manager.shutdown()
        return false
    }

    try {
        val data: JsonElement = when (cmd) {
            "info" -> {
                require(args.isEmpty()) { "usage: info" }
                val info = manager.localInfo()
                buildJsonObject {
                    put("device_id", info.deviceId)
                    put("device_name", info.deviceName)
                    put("device_type", ArmadaJson.encodeToJsonElement(info.deviceType))
                    put("capabilities", ArmadaJson.encodeToJsonElement(info.capabilities))
                    put("form_factor", ArmadaJson.encodeToJsonElement(info.formFactor))
                    put("tcp_port", info.tcpPort)
                    put("udp_port", info.udpPort)
                    put("cert_fingerprint", info.certFingerprint)
                    put("tailscale", ArmadaJson.encodeToJsonElement(info.tailscale))
                    put("allow_peer_relay", info.allowPeerRelay)
                    put("active_relay_count", info.activeRelayCount)
                }
            }
            "tailscale" -> {
                require(args.isEmpty()) { "usage: tailscale" }
                ArmadaJson.encodeToJsonElement(manager.tailscaleStatus())
            }
            "peers" -> {
                require(args.isEmpty()) { "usage: peers" }
                ArmadaJson.encodeToJsonElement(manager.listPeers())
            }
            "discover" -> {
                require(args.isEmpty()) { "usage: discover" }
                manager.triggerDiscovery()
                JsonNull
            }
            "connect" -> {
                require(args.size == 1) { "usage: connect <address>" }
                val id = manager.connectByAddressString(args[0])
                buildJsonObject { put("device_id", id) }
            }
            "pair" -> {
                require(args.size == 1) { "usage: pair <address|device_id>" }
                val target = args[0]
                val knownPeer = manager.listPeers().any { it.deviceId == target }
                val looksLikeUuid = runCatching { java.util.UUID.fromString(target) }.isSuccess
                val (devId, code) = if (knownPeer || looksLikeUuid) {
                    target to manager.requestPair(target)
                } else {
                    manager.requestPairByAddressString(target)
                }
                buildJsonObject {
                    put("device_id", devId)
                    put("verification_code", code)
                }
            }
            "approve" -> {
                require(args.size == 1) { "usage: approve <device_id>" }
                val id = args[0]
                manager.approvePair(id)
                buildJsonObject { put("device_id", id) }
            }
            "reject" -> {
                require(args.size == 1) { "usage: reject <device_id>" }
                val id = args[0]
                manager.rejectPair(id, null)
                buildJsonObject { put("device_id", id) }
            }
            "unpair" -> {
                require(args.size == 1) { "usage: unpair <device_id>" }
                val id = args[0]
                manager.unpairDevice(id)
                buildJsonObject { put("device_id", id) }
            }
            "battery" -> {
                require(args.size == 2) { "usage: battery <level|none> <true|false>" }
                val level = if (args[0].equals("none", ignoreCase = true)) {
                    null
                } else {
                    args[0].toIntOrNull() ?: throw IllegalArgumentException("invalid battery level: '${args[0]}'")
                }
                val charging = when (args[1].lowercase(Locale.ROOT)) {
                    "true" -> true
                    "false" -> false
                    else -> throw IllegalArgumentException("invalid charging boolean: '${args[1]}'")
                }
                val state = BatteryState(level = level, isCharging = charging, isPresent = level != null)
                manager.updateLocalBattery(state)
                buildJsonObject {
                    put("level", state.level)
                    put("is_charging", state.isCharging)
                }
            }
            "send" -> {
                require(args.size >= 2) { "usage: send <device_id> <path1> [<path2> ...]" }
                val deviceId = args[0]
                val sources = args.drop(1).map { path ->
                    val file = File(path)
                    if (!file.exists() || !file.isFile) {
                        throw IllegalArgumentException("file not found: $path")
                    }
                    LocalFileInputSource(file)
                }
                val snap = manager.sendFiles(deviceId, sources)
                buildJsonObject {
                    put("transfer_id", snap.transferId)
                    put("total_bytes", snap.totalBytes)
                }
            }
            "send-message" -> {
                require(args.size >= 2) { "usage: send-message <device_id> <text...>" }
                val rec = manager.sendMessage(args[0], args.drop(1).joinToString(" "))
                ArmadaJson.encodeToJsonElement(rec)
            }
            "share-url" -> {
                require(args.size >= 2) { "usage: share-url <device_id> <url> [title...]" }
                val title = if (args.size > 2) args.drop(2).joinToString(" ") else null
                val rec = manager.shareUrl(args[0], args[1], title)
                ArmadaJson.encodeToJsonElement(rec)
            }
            "messages" -> {
                require(args.size <= 1) { "usage: messages [device_id]" }
                ArmadaJson.encodeToJsonElement(manager.listMessages(args.firstOrNull()))
            }
            "sms-notify" -> {
                require(args.size >= 4) { "usage: sms-notify <device_id> <thread_key> <sender> <body...>" }
                val deviceId = args[0]
                val threadKey = args[1]
                val sender = args[2]
                val body = args.drop(3).joinToString(" ")
                val now = System.currentTimeMillis()
                val notifKey = "cli-notif-$now"
                val payload = SmsNotificationPayload(
                    notificationKey = notifKey,
                    threadKey = threadKey,
                    senderName = sender,
                    senderAddress = "+15550100",
                    conversationTitle = sender,
                    addresses = listOf("+15550100"),
                    isGroup = false,
                    body = body,
                    spans = listOf(SmsStyleSpan(0, minOf(body.codePointCount(0, body.length), 4), SmsStyleKind.BOLD)),
                    timestampMs = now,
                    transport = SmsTransport.RCS,
                    canReply = true,
                    replyKey = "rk-$threadKey",
                )
                manager.sendSmsNotification(deviceId, payload)
                buildJsonObject {
                    put("notification_key", notifKey)
                    put("thread_key", threadKey)
                }
            }
            "sms-reply-result" -> {
                require(args.size >= 5) { "usage: sms-reply-result <device_id> <request_id> <thread_key> <ok> <body_or_error...>" }
                val deviceId = args[0]
                val requestId = args[1]
                val threadKey = args[2]
                val ok = args[3].toBooleanStrictOrNull() ?: throw IllegalArgumentException("ok must be true/false")
                val text = args.drop(4).joinToString(" ")
                val msg = if (ok) {
                    SmsMessage(
                        id = "cli-reply-$requestId",
                        threadKey = threadKey,
                        senderName = "Me",
                        isOutgoing = true,
                        body = text,
                        timestampMs = System.currentTimeMillis(),
                        transport = SmsTransport.RCS,
                    )
                } else {
                    null
                }
                val result = SmsReplyResultPayload(
                    requestId = requestId,
                    threadKey = threadKey,
                    ok = ok,
                    error = if (ok) null else text,
                    transport = if (ok) SmsTransport.RCS else null,
                    message = msg,
                )
                manager.sendSmsReplyResult(deviceId, result)
                ArmadaJson.encodeToJsonElement(result)
            }
            "cancel" -> {
                require(args.size == 1) { "usage: cancel <transfer_id>" }
                val tid = args[0]
                manager.cancelTransfer(tid)
                buildJsonObject { put("transfer_id", tid) }
            }
            "set-capabilities" -> {
                require(args.size == 1) { "usage: set-capabilities <csv|none>" }
                val raw = args[0].trim()
                val caps = if (raw.isEmpty() || raw.equals("none", ignoreCase = true)) {
                    emptyList()
                } else {
                    normalizeCapabilities(raw.split(','))
                }
                manager.setCapabilities(caps)
                buildJsonObject {
                    put("capabilities", ArmadaJson.encodeToJsonElement(caps))
                }
            }
            "set-relay" -> {
                require(args.size == 1) { "usage: set-relay <on|off>" }
                val enabled = when (args[0].lowercase(Locale.ROOT)) {
                    "on", "true", "1" -> true
                    "off", "false", "0" -> false
                    else -> throw IllegalArgumentException("expected on|off")
                }
                manager.setAllowPeerRelay(enabled)
                buildJsonObject { put("allow_peer_relay", enabled) }
            }
            "access-list" -> {
                require(args.size == 1) { "usage: access-list <device_id>" }
                ArmadaJson.encodeToJsonElement(manager.getPeerAccessConfig(args[0]))
            }
            "access-add" -> {
                require(args.size >= 3) { "usage: access-add <device_id> <lan|tailscale|custom|relay> <target> [label...]" }
                val deviceId = args[0]
                val kind = when (args[1].lowercase(Locale.ROOT)) {
                    "lan" -> AccessMethodKind.LAN
                    "tailscale" -> AccessMethodKind.TAILSCALE
                    "custom" -> AccessMethodKind.CUSTOM
                    "relay" -> AccessMethodKind.RELAY
                    else -> throw IllegalArgumentException("unknown access kind: ${args[1]}")
                }
                val target = args[2]
                val label = if (args.size > 3) args.drop(3).joinToString(" ") else null
                val cur = manager.getPeerAccessConfig(deviceId)
                val method = AccessMethod(
                    id = "",
                    kind = kind,
                    label = label,
                    address = if (kind != AccessMethodKind.RELAY) target else null,
                    relayDeviceId = if (kind == AccessMethodKind.RELAY) target else null,
                    enabled = true,
                )
                val updated = manager.updatePeerAccessConfig(
                    deviceId,
                    cur.copy(accessMethods = cur.accessMethods + method),
                )
                ArmadaJson.encodeToJsonElement(updated)
            }
            "access-remove" -> {
                require(args.size == 2) { "usage: access-remove <device_id> <method_id>" }
                val deviceId = args[0]
                val methodId = args[1]
                val cur = manager.getPeerAccessConfig(deviceId)
                val nextPref = cur.preferredAccessMethodId.takeUnless { it == methodId }
                val updated = manager.updatePeerAccessConfig(
                    deviceId,
                    cur.copy(
                        accessMethods = cur.accessMethods.filterNot { it.id == methodId },
                        preferredAccessMethodId = nextPref,
                    ),
                )
                ArmadaJson.encodeToJsonElement(updated)
            }
            "access-prefer" -> {
                require(args.size == 2) { "usage: access-prefer <device_id> <auto|auto:lan|auto:tailscale|relay:<id>|<method_id>>" }
                val deviceId = args[0]
                val pref = args[1]
                val cur = manager.getPeerAccessConfig(deviceId)
                val updated = manager.updatePeerAccessConfig(
                    deviceId,
                    cur.copy(preferredAccessMethodId = if (pref.equals("auto", ignoreCase = true)) null else pref),
                )
                ArmadaJson.encodeToJsonElement(updated)
            }
            "access-toggle" -> {
                require(args.size == 3) { "usage: access-toggle <device_id> <auto_lan|auto_tailscale|auto_relay|<method_id>> <on|off>" }
                val deviceId = args[0]
                val key = args[1]
                val enabled = when (args[2].lowercase(Locale.ROOT)) {
                    "on", "true", "1" -> true
                    "off", "false", "0" -> false
                    else -> throw IllegalArgumentException("expected on|off")
                }
                val cur = manager.getPeerAccessConfig(deviceId)
                val next = when (key) {
                    "auto_lan" -> cur.copy(allowAutoLan = enabled)
                    "auto_tailscale" -> cur.copy(allowAutoTailscale = enabled)
                    "auto_relay" -> cur.copy(allowAutoRelay = enabled)
                    else -> {
                        if (cur.accessMethods.none { it.id == key }) {
                            throw IllegalArgumentException("unknown access method id: $key")
                        }
                        cur.copy(
                            accessMethods = cur.accessMethods.map {
                                if (it.id == key) it.copy(enabled = enabled) else it
                            },
                        )
                    }
                }
                ArmadaJson.encodeToJsonElement(manager.updatePeerAccessConfig(deviceId, next))
            }
            "connect-route" -> {
                require(args.size in 1..2) { "usage: connect-route <device_id> [route_id]" }
                val deviceId = args[0]
                val routeId = args.getOrNull(1)
                manager.connectPeerViaRoute(deviceId, routeId)
                buildJsonObject {
                    put("device_id", deviceId)
                    put("route_id", routeId)
                }
            }
            "network-changed" -> {
                require(args.isEmpty()) { "usage: network-changed" }
                manager.onNetworkChanged()
                JsonNull
            }
            else -> throw IllegalArgumentException("unknown command: $cmd")
        }
        emitter.emitCommandResult(cmd, ok = true, data = data, error = null)
    } catch (ce: CancellationException) {
        throw ce
    } catch (t: Throwable) {
        emitter.emitCommandResult(
            cmd = cmd,
            ok = false,
            data = JsonNull,
            error = t.message ?: t::class.java.simpleName,
        )
    }
    return true
}

private fun runCli(options: CliOptions) = runBlocking {
    val dataDir = File(options.dataDir)
    val downloadDir = options.resolvedDownloadDir()
    val batProvider = StaticBatteryProvider(BatteryState())
    val tailscaleProvider: TailscaleProvider = when {
        options.noTailscale -> NoopTailscaleProvider
        options.tailscalePeers.isNotEmpty() || options.tailscaleSelfIp != null ->
            StaticTailscaleProvider(
                TailscaleSnapshot(
                    available = true,
                    selfIp = options.tailscaleSelfIp,
                    probeTargets = options.tailscalePeers,
                ),
            )
        else -> JvmTailscaleProvider
    }
    val manager = ArmadaManager(
        config = options.toArmadaConfig(),
        identityStore = FileIdentityStore(dataDir),
        pairedStore = AtomicFilePairedDeviceStore(dataDir),
        outputSink = DirectoryFileOutputSink(downloadDir),
        mdnsProvider = NoopMdnsProvider,
        batteryProvider = batProvider,
        tailscaleProvider = tailscaleProvider,
    )
    val emitter = OutputEmitter(jsonMode = options.json)

    val eventJob = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) {
        manager.events.collect { event ->
            emitter.emitEvent(event)
        }
    }

    try {
        manager.start()
        emitter.emitStarted(manager.localInfo())

        val reader = BufferedReader(InputStreamReader(System.`in`))
        while (true) {
            val line = withContext(Dispatchers.IO) { reader.readLine() } ?: break
            if (line.isBlank()) continue
            val keepRunning = executeCommand(line, manager, emitter)
            if (!keepRunning) break
        }
    } finally {
        runCatching { manager.shutdown() }
        eventJob.cancelAndJoin()
    }
}

fun main(args: Array<String>) {
    when (val parsed = parseArgs(args)) {
        ParseResult.Help -> {
            System.out.print(usageText())
            System.out.flush()
        }
        is ParseResult.Error -> {
            System.err.println("error: ${parsed.message}")
            System.err.print(usageText())
            System.err.flush()
            exitProcess(2)
        }
        is ParseResult.Success -> {
            try {
                runCli(parsed.options)
            } catch (t: Throwable) {
                System.err.println("fatal: ${t.message ?: t::class.java.simpleName}")
                t.printStackTrace(System.err)
                exitProcess(1)
            }
        }
    }
}
