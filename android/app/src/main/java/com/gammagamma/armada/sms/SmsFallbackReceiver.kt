package com.gammagamma.armada.sms

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.provider.Telephony
import com.gammagamma.armada.protocol.SmsNotificationPayload
import com.gammagamma.armada.protocol.SmsTransport

/**
 * Fallback SMS receiver used only when Android Notification Access is NOT enabled.
 * Prevents duplicate notifications when [ArmadaNotificationListenerService] is connected.
 */
class SmsFallbackReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Telephony.Sms.Intents.SMS_RECEIVED_ACTION) return
        if (SmsNotificationBridge.listenerConnected.get()) return

        val messages = Telephony.Sms.Intents.getMessagesFromIntent(intent) ?: return
        if (messages.isEmpty()) return

        val grouped = LinkedHashMap<String, StringBuilder>()
        var latestTs = System.currentTimeMillis()
        for (sms in messages) {
            val addr = sms.displayOriginatingAddress ?: sms.originatingAddress ?: continue
            val body = sms.displayMessageBody ?: sms.messageBody ?: ""
            grouped.getOrPut(addr) { StringBuilder() }.append(body)
            if (sms.timestampMillis > 0L) {
                latestTs = sms.timestampMillis
            }
        }
        if (grouped.isEmpty()) return

        val avatarHelper = SmsAvatarHelper(context.applicationContext)
        val repo = SmsContentRepository(context.applicationContext, avatarHelper)
        val canSendSms = repo.hasSendSms()

        for ((address, bodySb) in grouped) {
            val body = bodySb.toString()
            if (body.isBlank()) continue
            val (contactName, resolvedAddr) = avatarHelper.lookupContactNameAndAddress(address, null)
            val senderName = contactName?.takeIf { it.isNotBlank() } ?: address
            val avatar = avatarHelper.lookupContactPhotoByAddress(resolvedAddr ?: address)
            val threadId = repo.findThreadIdByAddress(resolvedAddr ?: address)
            val threadKey = if (threadId != null) {
                "thread:$threadId"
            } else {
                "notif:${sha256ShortHex("sms:$address")}"
            }
            val payload = SmsNotificationPayload(
                notificationKey = "sms-fallback-$threadKey-$latestTs",
                threadKey = threadKey,
                senderName = senderName,
                senderAddress = resolvedAddr ?: address,
                conversationTitle = senderName,
                addresses = listOf(resolvedAddr ?: address),
                isGroup = false,
                body = body,
                timestampMs = latestTs,
                transport = SmsTransport.SMS,
                avatarHash = avatar?.hash,
                avatarPngBase64 = avatar?.base64,
                canReply = canSendSms,
                replyKey = null,
                silent = false,
            )
            SmsNotificationBridge.recordIncomingNotification(payload, emitEvent = true)
        }
    }
}
