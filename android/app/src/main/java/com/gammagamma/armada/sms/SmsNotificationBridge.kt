package com.gammagamma.armada.sms

import android.app.PendingIntent
import androidx.core.app.RemoteInput
import com.gammagamma.armada.protocol.SmsConversationSummary
import com.gammagamma.armada.protocol.SmsMessage
import com.gammagamma.armada.protocol.SmsNotificationDismissedPayload
import com.gammagamma.armada.protocol.SmsNotificationPayload
import com.gammagamma.armada.protocol.SmsTransport
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

data class ActiveNotificationReply(
    val replyKey: String,
    val notificationKey: String,
    val threadKey: String,
    val remoteInputs: Array<RemoteInput>,
    val pendingIntent: PendingIntent,
    val transport: SmsTransport,
    val addresses: List<String>,
    val conversationTitle: String,
)

sealed interface SmsBridgeEvent {
    data class Posted(val payload: SmsNotificationPayload) : SmsBridgeEvent
    data class Dismissed(val payload: SmsNotificationDismissedPayload) : SmsBridgeEvent
}

object SmsNotificationBridge {
    val listenerConnected = AtomicBoolean(false)

    private val _events = MutableSharedFlow<SmsBridgeEvent>(extraBufferCapacity = 128)
    val events: SharedFlow<SmsBridgeEvent> = _events.asSharedFlow()

    private val activeReplies = ConcurrentHashMap<String, ActiveNotificationReply>()
    private val threadToLatestReplyKey = ConcurrentHashMap<String, String>()
    private val notifKeyToReplyKey = ConcurrentHashMap<String, String>()
    private val notifKeyToThreadKey = ConcurrentHashMap<String, String>()
    private val lastPostedSignatures = ConcurrentHashMap<String, String>()

    private val mirroredConversations = ConcurrentHashMap<String, SmsConversationSummary>()
    private val mirroredMessages = ConcurrentHashMap<String, MutableList<SmsMessage>>()

    fun registerReply(entry: ActiveNotificationReply) {
        val oldReplyKey = notifKeyToReplyKey.put(entry.notificationKey, entry.replyKey)
        if (oldReplyKey != null && oldReplyKey != entry.replyKey) {
            activeReplies.remove(oldReplyKey)
        }
        activeReplies[entry.replyKey] = entry
        threadToLatestReplyKey[entry.threadKey] = entry.replyKey
        notifKeyToThreadKey[entry.notificationKey] = entry.threadKey
    }

    fun getReply(replyKey: String?): ActiveNotificationReply? =
        replyKey?.let { activeReplies[it] }

    fun latestReplyForThread(threadKey: String): ActiveNotificationReply? {
        val rk = threadToLatestReplyKey[threadKey] ?: return null
        return activeReplies[rk]
    }

    fun invalidateReply(replyKey: String) {
        val removed = activeReplies.remove(replyKey) ?: return
        notifKeyToReplyKey.remove(removed.notificationKey, replyKey)
        threadToLatestReplyKey.remove(removed.threadKey, replyKey)
    }

    fun shouldSkipDuplicateSignature(notificationKey: String, signature: String): Boolean {
        val prev = lastPostedSignatures.put(notificationKey, signature)
        return prev == signature
    }

    fun recordIncomingNotification(payload: SmsNotificationPayload, emitEvent: Boolean) {
        val existing = mirroredConversations[payload.threadKey]
        val nextUnread = if (payload.silent) {
            existing?.unreadCount ?: 0
        } else {
            (existing?.unreadCount ?: 0) + 1
        }
        val mergedAddresses = if (payload.addresses.isNotEmpty()) {
            payload.addresses
        } else {
            existing?.addresses ?: emptyList()
        }
        val mergedAvatarHash = payload.avatarHash ?: existing?.avatarHash
        val mergedAvatarB64 = payload.avatarPngBase64 ?: existing?.avatarPngBase64

        mirroredConversations[payload.threadKey] = SmsConversationSummary(
            threadKey = payload.threadKey,
            title = payload.conversationTitle.ifBlank { payload.senderName },
            addresses = mergedAddresses,
            isGroup = payload.isGroup,
            lastMessagePreview = truncatePreview(payload.body),
            lastTimestampMs = payload.timestampMs,
            unreadCount = nextUnread,
            transport = payload.transport,
            avatarHash = mergedAvatarHash,
            avatarPngBase64 = mergedAvatarB64,
            canReply = payload.canReply || (existing?.canReply == true),
            replyKey = payload.replyKey ?: existing?.replyKey,
        )

        val list = mirroredMessages.getOrPut(payload.threadKey) { mutableListOf() }
        synchronized(list) {
            for (m in payload.recent_messages_compat()) {
                upsertMessageLocked(list, m)
            }
            upsertMessageLocked(
                list,
                SmsMessage(
                    id = "notif-${payload.notificationKey.hashCode()}-${payload.timestampMs}",
                    threadKey = payload.threadKey,
                    senderName = payload.senderName,
                    senderAddress = payload.senderAddress,
                    isOutgoing = payload.isOutgoing,
                    body = payload.body,
                    spans = payload.spans,
                    attachments = payload.attachments,
                    timestampMs = payload.timestampMs,
                    transport = payload.transport,
                ),
            )
            while (list.size > 150) {
                list.removeAt(0)
            }
        }

        if (emitEvent) {
            _events.tryEmit(SmsBridgeEvent.Posted(payload))
        }
    }

    fun recordOutgoingReply(threadKey: String, message: SmsMessage, replyKey: String?) {
        val list = mirroredMessages.getOrPut(threadKey) { mutableListOf() }
        synchronized(list) {
            upsertMessageLocked(list, message)
            while (list.size > 150) {
                list.removeAt(0)
            }
        }
        val existing = mirroredConversations[threadKey]
        if (existing != null) {
            mirroredConversations[threadKey] = existing.copy(
                lastMessagePreview = "You: ${truncatePreview(message.body)}",
                lastTimestampMs = maxOf(existing.lastTimestampMs, message.timestampMs),
                unreadCount = 0,
                transport = message.transport,
                replyKey = replyKey ?: existing.replyKey,
            )
        }
    }

    fun handleNotificationRemoved(notificationKey: String): SmsNotificationDismissedPayload {
        val threadKey = notifKeyToThreadKey.remove(notificationKey)
        lastPostedSignatures.remove(notificationKey)
        val rk = notifKeyToReplyKey.remove(notificationKey)
        if (rk != null) {
            val removed = activeReplies.remove(rk)
            if (removed != null) {
                threadToLatestReplyKey.remove(removed.threadKey, rk)
            }
        }
        val payload = SmsNotificationDismissedPayload(
            notificationKey = notificationKey,
            threadKey = threadKey,
        )
        _events.tryEmit(SmsBridgeEvent.Dismissed(payload))
        return payload
    }

    fun listMirroredConversations(): List<SmsConversationSummary> =
        mirroredConversations.values.toList()

    fun listMirroredMessages(threadKey: String): List<SmsMessage> {
        val list = mirroredMessages[threadKey] ?: return emptyList()
        return synchronized(list) { list.toList() }
    }

    private fun upsertMessageLocked(list: MutableList<SmsMessage>, msg: SmsMessage) {
        val existingIdx = list.indexOfFirst {
            it.id == msg.id ||
                (it.isOutgoing == msg.isOutgoing &&
                    it.body == msg.body &&
                    kotlin.math.abs(it.timestampMs - msg.timestampMs) <= 5_000L)
        }
        if (existingIdx >= 0) {
            val prev = list[existingIdx]
            if (msg.spans.size >= prev.spans.size && msg.attachments.size >= prev.attachments.size) {
                list[existingIdx] = msg
            }
        } else {
            list.add(msg)
            list.sortBy { it.timestampMs }
        }
    }

    private fun SmsNotificationPayload.recent_messages_compat(): List<SmsMessage> = recentMessages
}
