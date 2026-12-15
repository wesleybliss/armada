package com.gammagamma.armada.sms

import android.app.Notification
import android.graphics.Bitmap
import android.graphics.drawable.BitmapDrawable
import android.os.Build
import android.provider.Telephony
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.text.TextUtils
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import androidx.core.app.RemoteInput
import com.gammagamma.armada.protocol.SmsAttachmentInfo
import com.gammagamma.armada.protocol.SmsMessage
import com.gammagamma.armada.protocol.SmsNotificationPayload
import com.gammagamma.armada.protocol.SmsTransport
import java.util.UUID

class ArmadaNotificationListenerService : NotificationListenerService() {
    private lateinit var avatarHelper: SmsAvatarHelper
    private lateinit var contentRepo: SmsContentRepository

    override fun onCreate() {
        super.onCreate()
        avatarHelper = SmsAvatarHelper(applicationContext)
        contentRepo = SmsContentRepository(applicationContext, avatarHelper)
    }

    override fun onListenerConnected() {
        super.onListenerConnected()
        activeInstance = this
        SmsNotificationBridge.listenerConnected.set(true)
        runCatching {
            activeNotifications?.forEach { sbn ->
                processPostedNotification(sbn, seedOnly = true)
            }
        }
    }

    override fun onListenerDisconnected() {
        if (activeInstance === this) {
            activeInstance = null
        }
        SmsNotificationBridge.listenerConnected.set(false)
        super.onListenerDisconnected()
    }

    override fun onDestroy() {
        if (activeInstance === this) {
            activeInstance = null
        }
        SmsNotificationBridge.listenerConnected.set(false)
        super.onDestroy()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        if (sbn == null) return
        processPostedNotification(sbn, seedOnly = false)
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        if (sbn == null) return
        val pkg = sbn.packageName ?: return
        val defaultSmsPkg = runCatching { Telephony.Sms.getDefaultSmsPackage(this) }.getOrNull()
        if (!isKnownSmsPackage(pkg, defaultSmsPkg)) return
        SmsNotificationBridge.handleNotificationRemoved(sbn.key)
    }

    private fun processPostedNotification(sbn: StatusBarNotification, seedOnly: Boolean) {
        val pkg = sbn.packageName ?: return
        val defaultSmsPkg = runCatching { Telephony.Sms.getDefaultSmsPackage(this) }.getOrNull()
        if (!isKnownSmsPackage(pkg, defaultSmsPkg)) return

        val notif = sbn.notification ?: return
        val flags = notif.flags
        if ((flags and Notification.FLAG_GROUP_SUMMARY) != 0 ||
            (flags and Notification.FLAG_ONGOING_EVENT) != 0 ||
            (flags and Notification.FLAG_FOREGROUND_SERVICE) != 0
        ) {
            return
        }
        if (notif.category in setOf(
                Notification.CATEGORY_SERVICE,
                Notification.CATEGORY_PROGRESS,
                Notification.CATEGORY_STATUS,
            )
        ) {
            return
        }

        val replyAction = findReplyAction(notif)
        val style = NotificationCompat.MessagingStyle.extractMessagingStyleFromNotification(notif)
        val styleMessages = style?.messages.orEmpty()

        val extras = notif.extras
        val fallbackTitle = extras?.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val fallbackText = extras?.getCharSequence(Notification.EXTRA_BIG_TEXT)
            ?: extras?.getCharSequence(Notification.EXTRA_TEXT)

        if (styleMessages.isEmpty() && replyAction == null) {
            if (notif.category != Notification.CATEGORY_MESSAGE || fallbackTitle.isBlank() || fallbackText.isNullOrBlank()) {
                return
            }
        }
        if (styleMessages.isEmpty() && fallbackText.isNullOrBlank()) {
            return
        }

        val latestStyleMsg = styleMessages.lastOrNull()
        val rawBodyCs: CharSequence = latestStyleMsg?.text
            ?: fallbackText
            ?: latestStyleMsg?.dataMimeType?.let { "Attachment ($it)" }
            ?: ""
        val bodyStr = rawBodyCs.toString()
        if (bodyStr.isBlank() && latestStyleMsg?.dataUri == null) return

        val latestTs = latestStyleMsg?.timestamp?.takeIf { it > 0L }
            ?: sbn.postTime.takeIf { it > 0L }
            ?: System.currentTimeMillis()
        val latestPerson = latestStyleMsg?.person
        val isSelfEcho = style != null && latestStyleMsg != null && isSelfMessage(latestPerson, style.user)

        val rawSenderName = latestPerson?.name?.toString()?.takeIf { it.isNotBlank() }
            ?: fallbackTitle.ifBlank { "Unknown" }

        val sig = "$latestTs|$rawSenderName|$bodyStr|${styleMessages.size}|$isSelfEcho"
        if (!seedOnly && SmsNotificationBridge.shouldSkipDuplicateSignature(sbn.key, sig)) {
            return
        }

        val isGroup = style?.isGroupConversation == true
        val convTitle = style?.conversationTitle?.toString()?.takeIf { it.isNotBlank() }
            ?: fallbackTitle.ifBlank { rawSenderName }

        // Resolve addresses from style participants and contact lookup
        val addressSet = LinkedHashSet<String>()
        var primarySenderAddress: String? = null
        var resolvedSenderName = rawSenderName

        if (!isSelfEcho) {
            val (contactName, addr) = avatarHelper.lookupContactNameAndAddress(
                addressHint = latestPerson?.uri?.takeIf { it.startsWith("tel:") }?.removePrefix("tel:")
                    ?: rawSenderName.takeIf { looksLikePhoneAddress(it) },
                personUri = latestPerson?.uri,
            )
            if (!addr.isNullOrBlank()) {
                primarySenderAddress = addr
                addressSet.add(addr)
            }
            if (!contactName.isNullOrBlank() && looksLikePhoneAddress(resolvedSenderName)) {
                resolvedSenderName = contactName
            }
        }

        for (m in styleMessages) {
            val p = m.person ?: continue
            if (style != null && isSelfMessage(p, style.user)) continue
            val (_, addr) = avatarHelper.lookupContactNameAndAddress(
                addressHint = p.uri?.takeIf { it.startsWith("tel:") }?.removePrefix("tel:")
                    ?: p.name?.toString()?.takeIf { looksLikePhoneAddress(it) },
                personUri = p.uri,
            )
            if (!addr.isNullOrBlank()) {
                addressSet.add(addr)
                if (primarySenderAddress == null) primarySenderAddress = addr
            }
        }
        if (addressSet.isEmpty() && looksLikePhoneAddress(convTitle)) {
            addressSet.add(convTitle)
            if (primarySenderAddress == null) primarySenderAddress = convTitle
        }

        val addresses = addressSet.toList()
        val matchedThreadId = if (contentRepo.hasReadSms()) {
            contentRepo.findThreadIdByAddresses(addresses)
                ?: if (addresses.isEmpty()) contentRepo.findThreadIdByRecentMessage(bodyStr, latestTs) else null
        } else {
            null
        }

        val shortcutId = NotificationCompat.getShortcutId(notif)
        val threadKey = if (matchedThreadId != null) {
            "thread:$matchedThreadId"
        } else {
            val seed = shortcutId?.takeIf { it.isNotBlank() }
                ?: if (isGroup) "group:$convTitle" else (primarySenderAddress ?: convTitle)
            "notif:${sha256ShortHex("$pkg:$seed")}"
        }

        val transport = detectTransport(
            packageName = pkg,
            hasRemoteInput = replyAction != null,
            body = bodyStr,
            timestampMs = latestTs,
            threadId = matchedThreadId,
        )

        val replyKey = if (replyAction != null) {
            val rk = "rk-${UUID.randomUUID()}"
            SmsNotificationBridge.registerReply(
                ActiveNotificationReply(
                    replyKey = rk,
                    notificationKey = sbn.key,
                    threadKey = threadKey,
                    remoteInputs = replyAction.first,
                    pendingIntent = replyAction.second,
                    transport = transport,
                    addresses = addresses,
                    conversationTitle = convTitle,
                ),
            )
            rk
        } else {
            null
        }

        val avatar = extractAvatar(notif, latestPerson, primarySenderAddress)
        val spans = extractRichSpans(rawBodyCs)
        val attachments = buildList {
            val mime = latestStyleMsg?.dataMimeType
            val uri = latestStyleMsg?.dataUri
            if (!mime.isNullOrBlank()) {
                add(
                    SmsAttachmentInfo(
                        partId = uri?.lastPathSegment,
                        mimeType = mime,
                        fileName = uri?.lastPathSegment,
                    ),
                )
            }
        }

        val recentMessages = styleMessages.takeLast(8).mapIndexed { idx, m ->
            val p = m.person
            val outgoing = style != null && isSelfMessage(p, style.user)
            val mName = if (outgoing) {
                "You"
            } else {
                p?.name?.toString()?.takeIf { it.isNotBlank() } ?: resolvedSenderName
            }
            val mText = m.text?.toString()
                ?: m.dataMimeType?.let { "Attachment ($it)" }
                ?: ""
            val mAttachments = if (!m.dataMimeType.isNullOrBlank()) {
                listOf(
                    SmsAttachmentInfo(
                        partId = m.dataUri?.lastPathSegment,
                        mimeType = m.dataMimeType!!,
                        fileName = m.dataUri?.lastPathSegment,
                    ),
                )
            } else {
                emptyList()
            }
            SmsMessage(
                id = "style-${sbn.key.hashCode()}-$idx-${m.timestamp}",
                threadKey = threadKey,
                senderName = mName,
                senderAddress = if (outgoing) null else primarySenderAddress,
                isOutgoing = outgoing,
                body = mText,
                spans = extractRichSpans(m.text),
                attachments = mAttachments,
                timestampMs = m.timestamp.takeIf { it > 0L } ?: latestTs,
                transport = transport,
            )
        }

        val payload = SmsNotificationPayload(
            notificationKey = sbn.key,
            threadKey = threadKey,
            senderName = if (isSelfEcho) "You" else resolvedSenderName,
            senderAddress = primarySenderAddress,
            conversationTitle = convTitle,
            addresses = addresses,
            isGroup = isGroup,
            body = bodyStr.ifBlank { "Attachment" },
            spans = spans,
            attachments = attachments,
            timestampMs = latestTs,
            transport = transport,
            avatarHash = avatar?.hash,
            avatarPngBase64 = avatar?.base64,
            canReply = replyKey != null || (addresses.size == 1 && contentRepo.hasSendSms()),
            replyKey = replyKey,
            isOutgoing = isSelfEcho,
            silent = seedOnly || isSelfEcho,
            recentMessages = recentMessages,
        )
        SmsNotificationBridge.recordIncomingNotification(payload, emitEvent = !seedOnly)
    }

    private fun detectTransport(
        packageName: String,
        hasRemoteInput: Boolean,
        body: String,
        timestampMs: Long,
        threadId: Long?,
    ): SmsTransport {
        if (contentRepo.hasReadSms()) {
            if (contentRepo.isRecentPlainSmsMatch(threadId, body, timestampMs)) {
                return SmsTransport.SMS
            }
            if (contentRepo.isRecentMmsMatch(threadId, timestampMs)) {
                return if (packageName == "com.google.android.apps.messaging" && hasRemoteInput) {
                    SmsTransport.RCS
                } else {
                    SmsTransport.MMS
                }
            }
            if (packageName == "com.google.android.apps.messaging" && hasRemoteInput) {
                return SmsTransport.RCS
            }
            return SmsTransport.SMS
        }
        return if (packageName == "com.google.android.apps.messaging" && hasRemoteInput) {
            SmsTransport.RCS
        } else {
            SmsTransport.NOTIFICATION
        }
    }

    private fun extractAvatar(
        notif: Notification,
        person: Person?,
        senderAddress: String?,
    ): EncodedAvatar? {
        avatarHelper.fromIconCompat(person?.icon)?.let { return it }

        val largeIconObj = notif.getLargeIcon()
        if (largeIconObj != null) {
            runCatching {
                val drawable = largeIconObj.loadDrawable(this)
                if (drawable is BitmapDrawable && drawable.bitmap != null) {
                    avatarHelper.fromBitmap(drawable.bitmap)?.let { return it }
                }
            }
        }
        @Suppress("DEPRECATION")
        val legacyLargeIcon: Bitmap? = notif.largeIcon
        if (legacyLargeIcon != null) {
            avatarHelper.fromBitmap(legacyLargeIcon)?.let { return it }
        }
        return avatarHelper.lookupContactPhotoByAddress(senderAddress)
    }

    private fun findReplyAction(notif: Notification): Pair<Array<RemoteInput>, android.app.PendingIntent>? {
        val count = NotificationCompat.getActionCount(notif)
        for (i in 0 until count) {
            val action = NotificationCompat.getAction(notif, i) ?: continue
            val inputs = action.remoteInputs
            val pi = action.actionIntent
            if (!inputs.isNullOrEmpty() && pi != null && inputs.any { it.allowFreeFormInput }) {
                return inputs to pi
            }
        }
        val wearableActions = NotificationCompat.WearableExtender(notif).actions
        for (action in wearableActions) {
            val inputs = action.remoteInputs
            val pi = action.actionIntent
            if (!inputs.isNullOrEmpty() && pi != null && inputs.any { it.allowFreeFormInput }) {
                return inputs to pi
            }
        }
        return null
    }

    private fun isSelfMessage(msgPerson: Person?, user: Person?): Boolean {
        if (msgPerson == null) return true
        if (user == null) return false
        if (!msgPerson.key.isNullOrBlank() && msgPerson.key == user.key) return true
        if (!msgPerson.uri.isNullOrBlank() && msgPerson.uri == user.uri) return true
        return !msgPerson.name.isNullOrBlank() && TextUtils.equals(msgPerson.name, user.name)
    }

    companion object {
        @Volatile
        private var activeInstance: ArmadaNotificationListenerService? = null

        fun cancelPhoneNotification(notificationKey: String) {
            runCatching {
                activeInstance?.cancelNotification(notificationKey)
            }
        }
    }
}
