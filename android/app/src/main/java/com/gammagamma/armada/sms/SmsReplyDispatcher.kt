package com.gammagamma.armada.sms

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.telephony.SmsManager
import androidx.core.app.RemoteInput
import com.gammagamma.armada.protocol.SmsMessage
import com.gammagamma.armada.protocol.SmsReplyPayload
import com.gammagamma.armada.protocol.SmsReplyResultPayload
import com.gammagamma.armada.protocol.SmsTransport
import com.gammagamma.armada.protocol.isValidSmsReplyText
import java.util.UUID

class SmsReplyDispatcher(
    private val context: Context,
    private val repo: SmsContentRepository,
) {
    fun dispatchReply(request: SmsReplyPayload): SmsReplyResultPayload {
        if (!isValidSmsReplyText(request.body)) {
            return SmsReplyResultPayload(
                requestId = request.requestId,
                threadKey = request.threadKey,
                ok = false,
                error = "Reply text cannot be empty",
            )
        }

        // 1. Prefer active notification RemoteInput (preserves RCS & group chats)
        val activeReply = SmsNotificationBridge.getReply(request.replyKey)
            ?: SmsNotificationBridge.latestReplyForThread(request.threadKey)

        if (activeReply != null) {
            val remoteSent = trySendViaRemoteInput(activeReply, request.body)
            if (remoteSent) {
                val msg = SmsMessage(
                    id = "reply-${UUID.randomUUID()}",
                    threadKey = request.threadKey,
                    senderName = "You",
                    isOutgoing = true,
                    body = request.body,
                    timestampMs = System.currentTimeMillis(),
                    transport = activeReply.transport,
                )
                SmsNotificationBridge.recordOutgoingReply(request.threadKey, msg, activeReply.replyKey)
                return SmsReplyResultPayload(
                    requestId = request.requestId,
                    threadKey = request.threadKey,
                    ok = true,
                    transport = activeReply.transport,
                    message = msg,
                )
            } else {
                SmsNotificationBridge.invalidateReply(activeReply.replyKey)
            }
        }

        // 2. Fallback to SmsManager for 1:1 phone addresses when SEND_SMS is granted
        val resolvedAddresses = request.addresses
            .ifEmpty { repo.resolveAddressesForThread(request.threadKey) }
            .filter { it.isNotBlank() }

        if (resolvedAddresses.isEmpty()) {
            return SmsReplyResultPayload(
                requestId = request.requestId,
                threadKey = request.threadKey,
                ok = false,
                error = "No active notification reply or recipient phone number available",
            )
        }
        if (resolvedAddresses.size > 1) {
            return SmsReplyResultPayload(
                requestId = request.requestId,
                threadKey = request.threadKey,
                ok = false,
                error = "Group chat reply requires an active phone notification",
            )
        }
        if (!repo.hasSendSms()) {
            return SmsReplyResultPayload(
                requestId = request.requestId,
                threadKey = request.threadKey,
                ok = false,
                error = "Notification expired and SEND_SMS permission is not granted on the phone",
            )
        }

        val targetAddr = resolvedAddresses.first()
        return runCatching {
            val smsMgr = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                context.getSystemService(SmsManager::class.java)
            } else {
                @Suppress("DEPRECATION")
                SmsManager.getDefault()
            } ?: error("SmsManager unavailable")

            val parts = smsMgr.divideMessage(request.body)
            if (parts.size <= 1) {
                smsMgr.sendTextMessage(targetAddr, null, request.body, null, null)
            } else {
                smsMgr.sendMultipartTextMessage(targetAddr, null, parts, null, null)
            }
            val msg = SmsMessage(
                id = "sms-out-${UUID.randomUUID()}",
                threadKey = request.threadKey,
                senderName = "You",
                isOutgoing = true,
                body = request.body,
                timestampMs = System.currentTimeMillis(),
                transport = SmsTransport.SMS,
            )
            SmsNotificationBridge.recordOutgoingReply(request.threadKey, msg, null)
            SmsReplyResultPayload(
                requestId = request.requestId,
                threadKey = request.threadKey,
                ok = true,
                transport = SmsTransport.SMS,
                message = msg,
            )
        }.getOrElse { err ->
            SmsReplyResultPayload(
                requestId = request.requestId,
                threadKey = request.threadKey,
                ok = false,
                error = err.message ?: "Failed to send SMS",
            )
        }
    }

    private fun trySendViaRemoteInput(
        activeReply: ActiveNotificationReply,
        body: String,
    ): Boolean {
        return try {
            val fillIn = Intent().apply {
                addFlags(Intent.FLAG_RECEIVER_FOREGROUND)
            }
            val bundle = Bundle()
            for (input in activeReply.remoteInputs) {
                bundle.putCharSequence(input.resultKey, body)
            }
            RemoteInput.addResultsToIntent(activeReply.remoteInputs, fillIn, bundle)
            RemoteInput.setResultsSource(fillIn, RemoteInput.SOURCE_FREE_FORM_INPUT)
            activeReply.pendingIntent.send(context, 0, fillIn)
            true
        } catch (_: PendingIntent.CanceledException) {
            false
        } catch (_: Throwable) {
            false
        }
    }
}
