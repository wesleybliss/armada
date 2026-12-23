package com.gammagamma.armada.protocol

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.io.IOException
import java.net.InetAddress
import java.util.UUID

object ProtocolConstants {
    const val PROTOCOL_VERSION: Int = 1
    const val DEFAULT_TCP_PORT: Int = 51716
    const val DEFAULT_UDP_PORT: Int = 51717
    const val MDNS_SERVICE_TYPE: String = "_armada._tcp."
    const val STREAM_CONTROL: Byte = 0x01
    const val STREAM_DATA: Byte = 0x02
    const val STREAM_RELAY: Byte = 0x03
    const val MAX_CONCURRENT_RELAYS: Int = 32
    const val MAX_FRAME_LEN: Int = 1_048_576
    const val DATA_CHUNK_SIZE: Int = 65_536
    const val UDP_MAGIC: String = "ARMADA_DISC"
    const val MAX_TEXT_MESSAGE_BYTES: Int = 16_384
    const val MAX_SHARE_URL_BYTES: Int = 8_192
    const val MAX_SHARE_TITLE_CHARS: Int = 256
    const val CAP_FILES: String = "files"
    const val CAP_MESSAGES: String = "messages"
    const val CAP_SHARE_URL: String = "share_url"
    const val CAP_SMS: String = "sms"
    const val MAX_CAPABILITIES_COUNT: Int = 32
    const val MAX_CAPABILITY_LEN: Int = 32
}

val ArmadaJson: Json = Json {
    ignoreUnknownKeys = true
    encodeDefaults = true
}

@Serializable
data class HostPort(
    val host: String,
    val port: Int,
) {
    override fun toString(): String = "$host:$port"

    companion object {
        fun parse(raw: String): HostPort {
            val trimmed = raw.trim()
            val idx = trimmed.lastIndexOf(':')
            require(idx > 0 && idx < trimmed.length - 1) { "invalid host:port '$raw'" }
            val host = trimmed.substring(0, idx).removePrefix("[").removeSuffix("]")
            val port = trimmed.substring(idx + 1).toInt()
            require(port in 1..65535) { "invalid port in '$raw'" }
            return HostPort(host, port)
        }

        fun fromInet(addr: InetAddress, port: Int): HostPort {
            val host = addr.hostAddress ?: addr.hostName
            return HostPort(host.substringBefore('%'), port)
        }

        fun parseWithDefaultPort(
            raw: String,
            defaultPort: Int = ProtocolConstants.DEFAULT_TCP_PORT,
        ): HostPort {
            val trimmed = raw.trim()
            require(trimmed.isNotEmpty()) { "invalid host:port '$raw'" }
            if (trimmed.startsWith('[')) {
                val close = trimmed.indexOf(']')
                require(close > 1) { "invalid IPv6 address '$raw'" }
                val host = trimmed.substring(1, close)
                val rest = trimmed.substring(close + 1)
                if (rest.isEmpty()) return HostPort(host, defaultPort)
                require(rest.startsWith(':')) { "invalid host:port '$raw'" }
                val port = rest.substring(1).toInt()
                require(port in 1..65535) { "invalid port in '$raw'" }
                return HostPort(host, port)
            }
            val firstColon = trimmed.indexOf(':')
            val lastColon = trimmed.lastIndexOf(':')
            return if (firstColon >= 0 && firstColon == lastColon) {
                val host = trimmed.substring(0, lastColon).trim()
                val port = trimmed.substring(lastColon + 1).toInt()
                require(host.isNotEmpty() && port in 1..65535) { "invalid host:port '$raw'" }
                HostPort(host, port)
            } else {
                HostPort(trimmed, defaultPort)
            }
        }
    }
}

@Serializable
enum class DeviceType {
    @SerialName("linux")
    LINUX,
    @SerialName("android")
    ANDROID,
}

object FormFactorSerializer : kotlinx.serialization.KSerializer<FormFactor> {
    override val descriptor: kotlinx.serialization.descriptors.SerialDescriptor =
        kotlinx.serialization.descriptors.PrimitiveSerialDescriptor(
            "FormFactor",
            kotlinx.serialization.descriptors.PrimitiveKind.STRING,
        )

    override fun serialize(encoder: kotlinx.serialization.encoding.Encoder, value: FormFactor) {
        encoder.encodeString(value.wireName ?: "unknown")
    }

    override fun deserialize(decoder: kotlinx.serialization.encoding.Decoder): FormFactor {
        val raw = runCatching { decoder.decodeString() }.getOrNull()
        return FormFactor.fromWire(raw) ?: FormFactor.UNKNOWN
    }
}

@Serializable(with = FormFactorSerializer::class)
enum class FormFactor(val wireName: String?) {
    PHONE("phone"),
    TABLET("tablet"),
    DESKTOP("desktop"),
    LAPTOP("laptop"),
    UNKNOWN(null),
    ;

    fun normalizedOrNull(): FormFactor? = if (this == UNKNOWN) null else this

    companion object {
        fun fromWire(raw: String?): FormFactor? = when (raw?.trim()?.lowercase()) {
            "phone" -> PHONE
            "tablet" -> TABLET
            "desktop" -> DESKTOP
            "laptop" -> LAPTOP
            else -> null
        }
    }
}

fun normalizeCapabilities(caps: Iterable<String>): List<String> {
    val set = sortedSetOf<String>()
    for (raw in caps) {
        val token = raw.trim().lowercase()
        if (token.isEmpty() || token.length > ProtocolConstants.MAX_CAPABILITY_LEN) continue
        val valid = token.all { ch ->
            ch in 'a'..'z' || ch in '0'..'9' || ch == '_' || ch == '-'
        }
        if (!valid) continue
        set.add(token)
        if (set.size >= ProtocolConstants.MAX_CAPABILITIES_COUNT) break
    }
    return set.toList()
}

fun defaultCapabilitiesFor(deviceType: DeviceType): List<String> = when (deviceType) {
    DeviceType.LINUX -> listOf(
        ProtocolConstants.CAP_FILES,
        ProtocolConstants.CAP_MESSAGES,
        ProtocolConstants.CAP_SHARE_URL,
    )
    DeviceType.ANDROID -> listOf(
        ProtocolConstants.CAP_FILES,
        ProtocolConstants.CAP_MESSAGES,
        ProtocolConstants.CAP_SHARE_URL,
        ProtocolConstants.CAP_SMS,
    )
}

fun supportsSms(deviceType: DeviceType, capabilities: List<String>?): Boolean =
    if (capabilities != null) {
        capabilities.contains(ProtocolConstants.CAP_SMS)
    } else {
        deviceType == DeviceType.ANDROID
    }

fun encodeMdnsCaps(caps: List<String>): String =
    normalizeCapabilities(caps).joinToString(",")

fun parseMdnsCaps(raw: String): List<String> =
    if (raw.isBlank()) emptyList() else normalizeCapabilities(raw.split(','))

@Serializable
enum class ConnectionState {
    @SerialName("disconnected")
    DISCONNECTED,
    @SerialName("connecting")
    CONNECTING,
    @SerialName("connected_unpaired")
    CONNECTED_UNPAIRED,
    @SerialName("connected_authenticated")
    CONNECTED_AUTHENTICATED,
    @SerialName("reconnecting")
    RECONNECTING,
}

@Serializable
data class BatteryState(
    val level: Int? = null,
    @SerialName("is_charging")
    val isCharging: Boolean = false,
    @SerialName("is_present")
    val isPresent: Boolean = false,
)

@Serializable
data class Envelope(
    val v: Int = ProtocolConstants.PROTOCOL_VERSION,
    val id: String = UUID.randomUUID().toString(),
    val ts: Long = System.currentTimeMillis(),
    val type: String,
    val payload: JsonElement,
)

@Serializable
data class HelloPayload(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    @SerialName("protocol_version") val protocolVersion: Int,
    @SerialName("tcp_port") val tcpPort: Int,
    @SerialName("cert_fingerprint") val certFingerprint: String,
    @SerialName("tailscale_ip") val tailscaleIp: String? = null,
    val capabilities: List<String>? = null,
    @SerialName("form_factor") val formFactor: FormFactor? = null,
    @SerialName("relay_supported") val relaySupported: Boolean? = null,
    @SerialName("relay_enabled") val relayEnabled: Boolean? = null,
    @SerialName("relayed_via") val relayedVia: String? = null,
    @SerialName("prefer_this_route") val preferThisRoute: Boolean? = null,
)

@Serializable
data class RelayPeersPayload(
    @SerialName("relay_enabled") val relayEnabled: Boolean,
    @SerialName("device_ids") val deviceIds: List<String> = emptyList(),
)

@Serializable
data class RelayStreamRequest(
    val version: Int = ProtocolConstants.PROTOCOL_VERSION,
    @SerialName("target_device_id") val targetDeviceId: String,
    @SerialName("hop_limit") val hopLimit: Int = 1,
    val visited: List<String> = emptyList(),
)

@Serializable
data class RelayStreamResponse(
    val ok: Boolean,
    val error: String? = null,
)

@Serializable
data class CapabilitiesUpdatedPayload(
    val capabilities: List<String> = emptyList(),
    @SerialName("form_factor") val formFactor: FormFactor? = null,
)

@Serializable
data class PairRequestPayload(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    @SerialName("cert_fingerprint") val certFingerprint: String,
    @SerialName("verification_code") val verificationCode: String,
)

@Serializable
data class PairResponsePayload(
    val accepted: Boolean,
    val reason: String? = null,
)

@Serializable
data class UnpairPayload(
    val reason: String? = null,
)

@Serializable
data class PingPayload(
    val seq: Long,
    @SerialName("sent_at_ms") val sentAtMs: Long,
)

@Serializable
data class PongPayload(
    val seq: Long,
    @SerialName("echo_sent_at_ms") val echoSentAtMs: Long,
)

@Serializable
data class BatteryStatusPayload(
    val level: Int? = null,
    @SerialName("is_charging") val isCharging: Boolean,
    @SerialName("is_present") val isPresent: Boolean,
)

@Serializable
data class FileOfferItem(
    @SerialName("file_id") val fileId: String,
    val name: String,
    val size: Long,
    @SerialName("mime_type") val mimeType: String? = null,
)

@Serializable
data class FileOfferPayload(
    @SerialName("transfer_id") val transferId: String,
    val items: List<FileOfferItem>,
)

@Serializable
data class FileAcceptPayload(
    @SerialName("transfer_id") val transferId: String,
    val accepted: Boolean,
    @SerialName("auth_token") val authToken: String? = null,
    val reason: String? = null,
)

@Serializable
data class FileProgressPayload(
    @SerialName("transfer_id") val transferId: String,
    @SerialName("file_id") val fileId: String,
    @SerialName("bytes_transferred") val bytesTransferred: Long,
    @SerialName("total_bytes") val totalBytes: Long,
)

@Serializable
data class FileCancelPayload(
    @SerialName("transfer_id") val transferId: String,
    val reason: String? = null,
)

@Serializable
data class FileCompletePayload(
    @SerialName("transfer_id") val transferId: String,
    val success: Boolean,
    val error: String? = null,
)

@Serializable
data class TextMessagePayload(
    @SerialName("message_id") val messageId: String,
    val text: String,
)

@Serializable
data class ShareUrlPayload(
    @SerialName("share_id") val shareId: String,
    val url: String,
    val title: String? = null,
)

@Serializable
data class SharedUrlRecord(
    @SerialName("share_id") val shareId: String,
    @SerialName("device_id") val deviceId: String,
    val url: String,
    val title: String? = null,
    @SerialName("timestamp_ms") val timestampMs: Long,
)

private fun hasAsciiPrefixIgnoreCase(s: String, prefix: String): Boolean {
    if (s.length < prefix.length) return false
    for (i in prefix.indices) {
        val a = s[i]
        val b = prefix[i]
        val lowerA = if (a in 'A'..'Z') (a.code + 32).toChar() else a
        val lowerB = if (b in 'A'..'Z') (b.code + 32).toChar() else b
        if (lowerA != lowerB) return false
    }
    return true
}

private fun isValidSharePort(portStr: String): Boolean {
    if (portStr.isEmpty() || portStr.length > 5 || !portStr.all { it in '0'..'9' }) return false
    val port = portStr.toIntOrNull() ?: return false
    return port in 1..65535
}

/**
 * Validates an HTTP(S) share URL (`1..=8192` UTF-8 bytes, no whitespace/control chars, valid host/port)
 * and normalizes the scheme to lowercase `http://` or `https://`. Returns `null` if invalid.
 */
fun validateAndNormalizeShareUrl(url: String): String? {
    if (url.isEmpty()) return null
    if (url.toByteArray(Charsets.UTF_8).size > ProtocolConstants.MAX_SHARE_URL_BYTES) return null
    for (ch in url) {
        if (ch.isWhitespace() || Character.isISOControl(ch.code)) return null
    }
    val (scheme, afterScheme) = when {
        hasAsciiPrefixIgnoreCase(url, "https://") -> "https://" to url.substring(8)
        hasAsciiPrefixIgnoreCase(url, "http://") -> "http://" to url.substring(7)
        else -> return null
    }
    val authEnd = afterScheme.indexOfAny(charArrayOf('/', '?', '#')).let {
        if (it < 0) afterScheme.length else it
    }
    val authority = afterScheme.substring(0, authEnd)
    if (authority.isEmpty()) return null
    val atIdx = authority.lastIndexOf('@')
    val hostport = if (atIdx >= 0) authority.substring(atIdx + 1) else authority
    if (hostport.isEmpty()) return null

    if (hostport.startsWith('[')) {
        val close = hostport.indexOf(']')
        if (close <= 1) return null
        val ipv6Inner = hostport.substring(1, close)
        if (!ipv6Inner.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == ':' || it == '.' }) {
            return null
        }
        val rest = hostport.substring(close + 1)
        if (rest.isNotEmpty()) {
            if (!rest.startsWith(':') || !isValidSharePort(rest.substring(1))) return null
        }
    } else {
        val colon = hostport.indexOf(':')
        val host: String
        val portOpt: String?
        if (colon >= 0) {
            host = hostport.substring(0, colon)
            portOpt = hostport.substring(colon + 1)
            if (portOpt.contains(':')) return null
        } else {
            host = hostport
            portOpt = null
        }
        if (host.isEmpty() ||
            host.any { it == '[' || it == ']' || it == '\\' } ||
            !host.any { it.isLetterOrDigit() }
        ) {
            return null
        }
        if (portOpt != null && !isValidSharePort(portOpt)) return null
    }

    return scheme + afterScheme
}

fun isValidShareUrl(url: String): Boolean = validateAndNormalizeShareUrl(url) != null

/** Normalizes an optional shared link title (control chars -> space, trim, cap to 256 code points). */
fun normalizeShareTitle(title: String?): String? {
    if (title == null) return null
    val sb = StringBuilder(title.length)
    for (ch in title) {
        sb.append(if (Character.isISOControl(ch.code)) ' ' else ch)
    }
    val tokens = sb.toString().trim().split(Regex("\\s+")).filter { it.isNotEmpty() }
    if (tokens.isEmpty()) return null
    val joined = tokens.joinToString(" ")
    val cpCount = joined.codePointCount(0, joined.length)
    if (cpCount <= ProtocolConstants.MAX_SHARE_TITLE_CHARS) return joined
    val endIndex = joined.offsetByCodePoints(0, ProtocolConstants.MAX_SHARE_TITLE_CHARS)
    return joined.substring(0, endIndex)
}

/** Returns true if [text] is a valid `text_message` body: 1..=16384 UTF-8 bytes. */
fun isValidMessageText(text: String): Boolean {
    if (text.isEmpty()) return false
    return text.toByteArray(Charsets.UTF_8).size <= ProtocolConstants.MAX_TEXT_MESSAGE_BYTES
}

/** Returns true if [body] is a valid non-blank `sms_reply` body: 1..=16384 UTF-8 bytes. */
fun isValidSmsReplyText(body: String): Boolean {
    if (body.isBlank()) return false
    return body.toByteArray(Charsets.UTF_8).size <= ProtocolConstants.MAX_TEXT_MESSAGE_BYTES
}

@Serializable
enum class SmsTransport {
    @SerialName("sms")
    SMS,
    @SerialName("mms")
    MMS,
    @SerialName("rcs")
    RCS,
    @SerialName("notification")
    NOTIFICATION,
}

@Serializable
enum class SmsStyleKind {
    @SerialName("bold")
    BOLD,
    @SerialName("italic")
    ITALIC,
    @SerialName("underline")
    UNDERLINE,
    @SerialName("strikethrough")
    STRIKETHROUGH,
    @SerialName("monospace")
    MONOSPACE,
    @SerialName("link")
    LINK,
}

@Serializable
data class SmsStyleSpan(
    val start: Int,
    val end: Int,
    val style: SmsStyleKind,
    val url: String? = null,
)

@Serializable
data class SmsAttachmentInfo(
    @SerialName("part_id") val partId: String? = null,
    @SerialName("mime_type") val mimeType: String,
    @SerialName("file_name") val fileName: String? = null,
    @SerialName("size_bytes") val sizeBytes: Long? = null,
    @SerialName("thumbnail_base64") val thumbnailBase64: String? = null,
)

@Serializable
data class SmsMessage(
    val id: String,
    @SerialName("thread_key") val threadKey: String,
    @SerialName("sender_name") val senderName: String,
    @SerialName("sender_address") val senderAddress: String? = null,
    @SerialName("is_outgoing") val isOutgoing: Boolean,
    val body: String,
    val spans: List<SmsStyleSpan> = emptyList(),
    val attachments: List<SmsAttachmentInfo> = emptyList(),
    @SerialName("timestamp_ms") val timestampMs: Long,
    val transport: SmsTransport = SmsTransport.NOTIFICATION,
)

@Serializable
data class SmsConversationSummary(
    @SerialName("thread_key") val threadKey: String,
    val title: String,
    val addresses: List<String> = emptyList(),
    @SerialName("is_group") val isGroup: Boolean,
    @SerialName("last_message_preview") val lastMessagePreview: String,
    @SerialName("last_timestamp_ms") val lastTimestampMs: Long,
    @SerialName("unread_count") val unreadCount: Int = 0,
    val transport: SmsTransport = SmsTransport.NOTIFICATION,
    @SerialName("avatar_hash") val avatarHash: String? = null,
    @SerialName("avatar_png_base64") val avatarPngBase64: String? = null,
    @SerialName("can_reply") val canReply: Boolean = false,
    @SerialName("reply_key") val replyKey: String? = null,
)

@Serializable
data class SmsNotificationPayload(
    @SerialName("notification_key") val notificationKey: String,
    @SerialName("thread_key") val threadKey: String,
    @SerialName("sender_name") val senderName: String,
    @SerialName("sender_address") val senderAddress: String? = null,
    @SerialName("conversation_title") val conversationTitle: String,
    val addresses: List<String> = emptyList(),
    @SerialName("is_group") val isGroup: Boolean = false,
    val body: String,
    val spans: List<SmsStyleSpan> = emptyList(),
    val attachments: List<SmsAttachmentInfo> = emptyList(),
    @SerialName("timestamp_ms") val timestampMs: Long,
    val transport: SmsTransport = SmsTransport.NOTIFICATION,
    @SerialName("avatar_hash") val avatarHash: String? = null,
    @SerialName("avatar_png_base64") val avatarPngBase64: String? = null,
    @SerialName("can_reply") val canReply: Boolean = false,
    @SerialName("reply_key") val replyKey: String? = null,
    @SerialName("is_outgoing") val isOutgoing: Boolean = false,
    val silent: Boolean = false,
    @SerialName("recent_messages") val recentMessages: List<SmsMessage> = emptyList(),
)

@Serializable
data class SmsNotificationDismissedPayload(
    @SerialName("notification_key") val notificationKey: String,
    @SerialName("thread_key") val threadKey: String? = null,
)

@Serializable
data class SmsReplyPayload(
    @SerialName("request_id") val requestId: String,
    @SerialName("thread_key") val threadKey: String,
    @SerialName("reply_key") val replyKey: String? = null,
    val addresses: List<String> = emptyList(),
    val body: String,
)

@Serializable
data class SmsReplyResultPayload(
    @SerialName("request_id") val requestId: String,
    @SerialName("thread_key") val threadKey: String,
    val ok: Boolean,
    val error: String? = null,
    val transport: SmsTransport? = null,
    val message: SmsMessage? = null,
)

@Serializable
data class SmsConversationsRequestPayload(
    @SerialName("request_id") val requestId: String,
    val limit: Int = 50,
)

@Serializable
data class SmsConversationsResponsePayload(
    @SerialName("request_id") val requestId: String,
    val conversations: List<SmsConversationSummary> = emptyList(),
    @SerialName("has_sms_history_permission") val hasSmsHistoryPermission: Boolean = false,
    @SerialName("has_send_sms_permission") val hasSendSmsPermission: Boolean = false,
    @SerialName("has_notification_access") val hasNotificationAccess: Boolean = false,
)

@Serializable
data class SmsMessagesRequestPayload(
    @SerialName("request_id") val requestId: String,
    @SerialName("thread_key") val threadKey: String,
    val limit: Int = 50,
    @SerialName("before_ts_ms") val beforeTsMs: Long? = null,
)

@Serializable
data class SmsMessagesResponsePayload(
    @SerialName("request_id") val requestId: String,
    @SerialName("thread_key") val threadKey: String,
    val messages: List<SmsMessage> = emptyList(),
    @SerialName("has_more") val hasMore: Boolean = false,
)

@Serializable
data class ErrorPayload(
    val code: String,
    val message: String,
)

sealed interface ControlMessage {
    val msgType: String
    val requiresAuthentication: Boolean

    data class Hello(val payload: HelloPayload) : ControlMessage {
        override val msgType = "hello"
        override val requiresAuthentication = false
    }

    data class PairRequest(val payload: PairRequestPayload) : ControlMessage {
        override val msgType = "pair_request"
        override val requiresAuthentication = false
    }

    data class PairResponse(val payload: PairResponsePayload) : ControlMessage {
        override val msgType = "pair_response"
        override val requiresAuthentication = false
    }

    data class Unpair(val payload: UnpairPayload) : ControlMessage {
        override val msgType = "unpair"
        override val requiresAuthentication = true
    }

    data class Ping(val payload: PingPayload) : ControlMessage {
        override val msgType = "ping"
        override val requiresAuthentication = false
    }

    data class Pong(val payload: PongPayload) : ControlMessage {
        override val msgType = "pong"
        override val requiresAuthentication = false
    }

    data class BatteryStatus(val payload: BatteryStatusPayload) : ControlMessage {
        override val msgType = "battery_status"
        override val requiresAuthentication = true
    }

    data class FileOffer(val payload: FileOfferPayload) : ControlMessage {
        override val msgType = "file_offer"
        override val requiresAuthentication = true
    }

    data class FileAccept(val payload: FileAcceptPayload) : ControlMessage {
        override val msgType = "file_accept"
        override val requiresAuthentication = true
    }

    data class FileProgress(val payload: FileProgressPayload) : ControlMessage {
        override val msgType = "file_progress"
        override val requiresAuthentication = true
    }

    data class FileCancel(val payload: FileCancelPayload) : ControlMessage {
        override val msgType = "file_cancel"
        override val requiresAuthentication = true
    }

    data class FileComplete(val payload: FileCompletePayload) : ControlMessage {
        override val msgType = "file_complete"
        override val requiresAuthentication = true
    }

    data class TextMessage(val payload: TextMessagePayload) : ControlMessage {
        override val msgType = "text_message"
        override val requiresAuthentication = true
    }

    data class ShareUrl(val payload: ShareUrlPayload) : ControlMessage {
        override val msgType = "share_url"
        override val requiresAuthentication = true
    }

    data class CapabilitiesUpdated(val payload: CapabilitiesUpdatedPayload) : ControlMessage {
        override val msgType = "capabilities_updated"
        override val requiresAuthentication = true
    }

    data class RelayPeers(val payload: RelayPeersPayload) : ControlMessage {
        override val msgType = "relay_peers"
        override val requiresAuthentication = true
    }

    data class SmsNotification(val payload: SmsNotificationPayload) : ControlMessage {
        override val msgType = "sms_notification"
        override val requiresAuthentication = true
    }

    data class SmsNotificationDismissed(val payload: SmsNotificationDismissedPayload) : ControlMessage {
        override val msgType = "sms_notification_dismissed"
        override val requiresAuthentication = true
    }

    data class SmsReply(val payload: SmsReplyPayload) : ControlMessage {
        override val msgType = "sms_reply"
        override val requiresAuthentication = true
    }

    data class SmsReplyResult(val payload: SmsReplyResultPayload) : ControlMessage {
        override val msgType = "sms_reply_result"
        override val requiresAuthentication = true
    }

    data class SmsConversationsRequest(val payload: SmsConversationsRequestPayload) : ControlMessage {
        override val msgType = "sms_conversations_request"
        override val requiresAuthentication = true
    }

    data class SmsConversationsResponse(val payload: SmsConversationsResponsePayload) : ControlMessage {
        override val msgType = "sms_conversations_response"
        override val requiresAuthentication = true
    }

    data class SmsMessagesRequest(val payload: SmsMessagesRequestPayload) : ControlMessage {
        override val msgType = "sms_messages_request"
        override val requiresAuthentication = true
    }

    data class SmsMessagesResponse(val payload: SmsMessagesResponsePayload) : ControlMessage {
        override val msgType = "sms_messages_response"
        override val requiresAuthentication = true
    }

    data class Error(val payload: ErrorPayload) : ControlMessage {
        override val msgType = "error"
        override val requiresAuthentication = false
    }

    fun toEnvelope(): Envelope {
        val elem = when (this) {
            is Hello -> ArmadaJson.encodeToJsonElement(payload)
            is PairRequest -> ArmadaJson.encodeToJsonElement(payload)
            is PairResponse -> ArmadaJson.encodeToJsonElement(payload)
            is Unpair -> ArmadaJson.encodeToJsonElement(payload)
            is Ping -> ArmadaJson.encodeToJsonElement(payload)
            is Pong -> ArmadaJson.encodeToJsonElement(payload)
            is BatteryStatus -> ArmadaJson.encodeToJsonElement(payload)
            is FileOffer -> ArmadaJson.encodeToJsonElement(payload)
            is FileAccept -> ArmadaJson.encodeToJsonElement(payload)
            is FileProgress -> ArmadaJson.encodeToJsonElement(payload)
            is FileCancel -> ArmadaJson.encodeToJsonElement(payload)
            is FileComplete -> ArmadaJson.encodeToJsonElement(payload)
            is TextMessage -> ArmadaJson.encodeToJsonElement(payload)
            is ShareUrl -> ArmadaJson.encodeToJsonElement(payload)
            is CapabilitiesUpdated -> ArmadaJson.encodeToJsonElement(payload)
            is RelayPeers -> ArmadaJson.encodeToJsonElement(payload)
            is SmsNotification -> ArmadaJson.encodeToJsonElement(payload)
            is SmsNotificationDismissed -> ArmadaJson.encodeToJsonElement(payload)
            is SmsReply -> ArmadaJson.encodeToJsonElement(payload)
            is SmsReplyResult -> ArmadaJson.encodeToJsonElement(payload)
            is SmsConversationsRequest -> ArmadaJson.encodeToJsonElement(payload)
            is SmsConversationsResponse -> ArmadaJson.encodeToJsonElement(payload)
            is SmsMessagesRequest -> ArmadaJson.encodeToJsonElement(payload)
            is SmsMessagesResponse -> ArmadaJson.encodeToJsonElement(payload)
            is Error -> ArmadaJson.encodeToJsonElement(payload)
        }
        return Envelope(
            v = ProtocolConstants.PROTOCOL_VERSION,
            id = UUID.randomUUID().toString(),
            ts = System.currentTimeMillis(),
            type = msgType,
            payload = elem,
        )
    }

    companion object {
        fun fromEnvelope(env: Envelope): ControlMessage {
            if (env.v != ProtocolConstants.PROTOCOL_VERSION) {
                throw ProtocolException("unsupported protocol version: ${env.v}")
            }
            return when (env.type) {
                "hello" -> Hello(ArmadaJson.decodeFromJsonElement(env.payload))
                "pair_request" -> PairRequest(ArmadaJson.decodeFromJsonElement(env.payload))
                "pair_response" -> PairResponse(ArmadaJson.decodeFromJsonElement(env.payload))
                "unpair" -> Unpair(ArmadaJson.decodeFromJsonElement(env.payload))
                "ping" -> Ping(ArmadaJson.decodeFromJsonElement(env.payload))
                "pong" -> Pong(ArmadaJson.decodeFromJsonElement(env.payload))
                "battery_status" -> BatteryStatus(ArmadaJson.decodeFromJsonElement(env.payload))
                "file_offer" -> FileOffer(ArmadaJson.decodeFromJsonElement(env.payload))
                "file_accept" -> FileAccept(ArmadaJson.decodeFromJsonElement(env.payload))
                "file_progress" -> FileProgress(ArmadaJson.decodeFromJsonElement(env.payload))
                "file_cancel" -> FileCancel(ArmadaJson.decodeFromJsonElement(env.payload))
                "file_complete" -> FileComplete(ArmadaJson.decodeFromJsonElement(env.payload))
                "text_message" -> TextMessage(ArmadaJson.decodeFromJsonElement(env.payload))
                "share_url" -> ShareUrl(ArmadaJson.decodeFromJsonElement(env.payload))
                "capabilities_updated" -> CapabilitiesUpdated(ArmadaJson.decodeFromJsonElement(env.payload))
                "relay_peers" -> RelayPeers(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_notification" -> SmsNotification(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_notification_dismissed" -> SmsNotificationDismissed(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_reply" -> SmsReply(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_reply_result" -> SmsReplyResult(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_conversations_request" -> SmsConversationsRequest(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_conversations_response" -> SmsConversationsResponse(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_messages_request" -> SmsMessagesRequest(ArmadaJson.decodeFromJsonElement(env.payload))
                "sms_messages_response" -> SmsMessagesResponse(ArmadaJson.decodeFromJsonElement(env.payload))
                "error" -> Error(ArmadaJson.decodeFromJsonElement(env.payload))
                else -> throw ProtocolException("unknown control message type: ${env.type}")
            }
        }
    }
}

@Serializable
data class DataStreamHeader(
    val version: Int = 1,
    @SerialName("transfer_id") val transferId: String,
    @SerialName("file_id") val fileId: String,
    @SerialName("auth_token") val authToken: String,
)

@Serializable
data class DataStreamFooter(
    val sha256: String,
    @SerialName("total_bytes") val totalBytes: Long,
)

@Serializable
data class DataStreamAck(
    val ok: Boolean,
    @SerialName("saved_path") val savedPath: String? = null,
    val error: String? = null,
)

@Serializable
enum class UdpPacketKind {
    @SerialName("announce")
    ANNOUNCE,
    @SerialName("probe")
    PROBE,
    @SerialName("response")
    RESPONSE,
}

@Serializable
data class UdpDiscoveryPacket(
    val magic: String = ProtocolConstants.UDP_MAGIC,
    val v: Int = ProtocolConstants.PROTOCOL_VERSION,
    val kind: UdpPacketKind,
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    @SerialName("tcp_port") val tcpPort: Int,
    @SerialName("reply_port") val replyPort: Int,
    @SerialName("fp_prefix") val fpPrefix: String,
    val capabilities: List<String>? = null,
    @SerialName("form_factor") val formFactor: FormFactor? = null,
)

class ProtocolException(message: String, cause: Throwable? = null) : IOException(message, cause)

object FrameCodec {
    fun writeFrame(out: DataOutputStream, bytes: ByteArray) {
        if (bytes.isEmpty() || bytes.size > ProtocolConstants.MAX_FRAME_LEN) {
            throw ProtocolException("invalid outgoing frame length: ${bytes.size}")
        }
        out.writeInt(bytes.size)
        out.write(bytes)
        out.flush()
    }

    fun readFrame(input: DataInputStream): ByteArray {
        val len = try {
            input.readInt()
        } catch (e: EOFException) {
            throw e
        }
        if (len <= 0 || len > ProtocolConstants.MAX_FRAME_LEN) {
            throw ProtocolException("invalid incoming frame length: $len")
        }
        val buf = ByteArray(len)
        input.readFully(buf)
        return buf
    }

    inline fun <reified T> writeJsonFrame(out: DataOutputStream, value: T) {
        val json = ArmadaJson.encodeToString(value)
        writeFrame(out, json.toByteArray(Charsets.UTF_8))
    }

    inline fun <reified T> readJsonFrame(input: DataInputStream): T {
        val bytes = readFrame(input)
        return ArmadaJson.decodeFromString(bytes.toString(Charsets.UTF_8))
    }

    fun writeControlMessage(out: DataOutputStream, msg: ControlMessage) {
        writeJsonFrame(out, msg.toEnvelope())
    }

    fun readControlMessage(input: DataInputStream): ControlMessage {
        val env: Envelope = readJsonFrame(input)
        return ControlMessage.fromEnvelope(env)
    }
}
