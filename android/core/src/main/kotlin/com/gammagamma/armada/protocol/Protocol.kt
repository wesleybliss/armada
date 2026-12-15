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
    const val MAX_FRAME_LEN: Int = 1_048_576
    const val DATA_CHUNK_SIZE: Int = 65_536
    const val UDP_MAGIC: String = "ARMADA_DISC"
    const val MAX_TEXT_MESSAGE_BYTES: Int = 16_384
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
    }
}

@Serializable
enum class DeviceType {
    @SerialName("linux")
    LINUX,
    @SerialName("android")
    ANDROID,
}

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
