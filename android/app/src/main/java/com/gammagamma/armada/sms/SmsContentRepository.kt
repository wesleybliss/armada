package com.gammagamma.armada.sms

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.Telephony
import android.util.Base64
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.gammagamma.armada.protocol.SmsAttachmentInfo
import com.gammagamma.armada.protocol.SmsConversationSummary
import com.gammagamma.armada.protocol.SmsMessage
import com.gammagamma.armada.protocol.SmsTransport
import java.io.ByteArrayOutputStream
import kotlin.math.max
import kotlin.math.min

class SmsContentRepository(
    private val context: Context,
    private val avatarHelper: SmsAvatarHelper = SmsAvatarHelper(context),
) {
    fun hasReadSms(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.READ_SMS) ==
            PackageManager.PERMISSION_GRANTED

    fun hasSendSms(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.SEND_SMS) ==
            PackageManager.PERMISSION_GRANTED

    fun hasReadContacts(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.READ_CONTACTS) ==
            PackageManager.PERMISSION_GRANTED

    fun hasNotificationAccess(): Boolean =
        SmsNotificationBridge.listenerConnected.get() ||
            NotificationManagerCompat.getEnabledListenerPackages(context).contains(context.packageName)

    fun loadConversations(limit: Int = 50): List<SmsConversationSummary> {
        val canSend = hasSendSms()
        val mirroredMap = SmsNotificationBridge.listMirroredConversations()
            .associateBy { it.threadKey }
            .toMutableMap()

        val resultMap = LinkedHashMap<String, SmsConversationSummary>()
        var inlineAvatarBytes = 0
        val maxInlineAvatarBytes = 256 * 1024

        if (hasReadSms()) {
            val canonicalAddrs = loadCanonicalAddresses()
            val dbThreads = querySimpleConversations(limit, canonicalAddrs)
                .ifEmpty { querySmsGroupedConversations(limit) }

            for (row in dbThreads) {
                val threadKey = "thread:${row.threadId}"
                val mirrored = mirroredMap.remove(threadKey)
                val resolvedNames = ArrayList<String>(row.addresses.size)
                var firstAvatar: EncodedAvatar? = null

                for (addr in row.addresses) {
                    val (name, resolvedAddr) = avatarHelper.lookupContactNameAndAddress(addr, null)
                    resolvedNames.add(name?.takeIf { it.isNotBlank() } ?: resolvedAddr ?: addr)
                    if (firstAvatar == null && row.addresses.size == 1 && inlineAvatarBytes < maxInlineAvatarBytes) {
                        val av = avatarHelper.lookupContactPhotoByAddress(resolvedAddr ?: addr, targetSize = 64)
                        if (av != null && inlineAvatarBytes + av.byteSize <= maxInlineAvatarBytes) {
                            inlineAvatarBytes += av.byteSize
                            firstAvatar = av
                        }
                    }
                }

                val title = when {
                    mirrored != null && mirrored.title.isNotBlank() -> mirrored.title
                    resolvedNames.isNotEmpty() -> resolvedNames.joinToString(", ")
                    else -> "Conversation ${row.threadId}"
                }
                val isGroup = row.addresses.size > 1 || (mirrored?.isGroup == true)
                val activeReply = SmsNotificationBridge.latestReplyForThread(threadKey)
                val transport = when {
                    mirrored != null && mirrored.lastTimestampMs >= row.dateMs - 5_000L -> mirrored.transport
                    else -> SmsTransport.SMS
                }
                val preview = when {
                    mirrored != null && mirrored.lastTimestampMs > row.dateMs -> mirrored.lastMessagePreview
                    row.snippet.isNotBlank() -> truncatePreview(row.snippet)
                    mirrored != null -> mirrored.lastMessagePreview
                    else -> ""
                }
                val lastTs = max(row.dateMs, mirrored?.lastTimestampMs ?: 0L)
                val avatarHash = mirrored?.avatarHash ?: firstAvatar?.hash
                val avatarB64 = if (mirrored?.avatarPngBase64 != null && inlineAvatarBytes + mirrored.avatarPngBase64!!.length <= maxInlineAvatarBytes) {
                    inlineAvatarBytes += mirrored.avatarPngBase64!!.length
                    mirrored.avatarPngBase64
                } else {
                    firstAvatar?.base64
                }

                resultMap[threadKey] = SmsConversationSummary(
                    threadKey = threadKey,
                    title = title,
                    addresses = row.addresses.ifEmpty { mirrored?.addresses.orEmpty() },
                    isGroup = isGroup,
                    lastMessagePreview = preview,
                    lastTimestampMs = lastTs,
                    unreadCount = max(row.unreadCount, mirrored?.unreadCount ?: 0),
                    transport = transport,
                    avatarHash = avatarHash,
                    avatarPngBase64 = avatarB64,
                    canReply = activeReply != null || (row.addresses.size == 1 && canSend),
                    replyKey = activeReply?.replyKey ?: mirrored?.replyKey,
                )
            }
        }

        // Preserve any remaining mirrored (e.g. notification-only RCS) conversations
        for ((threadKey, m) in mirroredMap) {
            val activeReply = SmsNotificationBridge.latestReplyForThread(threadKey)
            val b64 = if (m.avatarPngBase64 != null && inlineAvatarBytes + m.avatarPngBase64!!.length <= maxInlineAvatarBytes) {
                inlineAvatarBytes += m.avatarPngBase64!!.length
                m.avatarPngBase64
            } else {
                null
            }
            resultMap[threadKey] = m.copy(
                avatarPngBase64 = b64,
                canReply = activeReply != null || (m.addresses.size == 1 && canSend),
                replyKey = activeReply?.replyKey ?: m.replyKey,
            )
        }

        return resultMap.values
            .sortedByDescending { it.lastTimestampMs }
            .take(limit.coerceIn(1, 200))
    }

    fun loadThreadMessages(
        threadKey: String,
        limit: Int = 50,
        beforeTsMs: Long? = null,
    ): Pair<List<SmsMessage>, Boolean> {
        val merged = ArrayList<SmsMessage>()
        val threadId = parseThreadId(threadKey)

        if (threadId != null && hasReadSms()) {
            merged.addAll(querySmsForThread(threadId, threadKey, limit, beforeTsMs))
            merged.addAll(queryMmsForThread(threadId, threadKey, limit, beforeTsMs))
        }

        for (m in SmsNotificationBridge.listMirroredMessages(threadKey)) {
            if (beforeTsMs != null && m.timestampMs >= beforeTsMs) continue
            val dupIdx = merged.indexOfFirst {
                it.id == m.id ||
                    (it.isOutgoing == m.isOutgoing &&
                        it.body == m.body &&
                        kotlin.math.abs(it.timestampMs - m.timestampMs) <= 15_000L)
            }
            if (dupIdx >= 0) {
                val existing = merged[dupIdx]
                merged[dupIdx] = existing.copy(
                    spans = if (m.spans.isNotEmpty()) m.spans else existing.spans,
                    attachments = if (m.attachments.isNotEmpty() && existing.attachments.isEmpty()) m.attachments else existing.attachments,
                    transport = if (m.transport == SmsTransport.RCS) SmsTransport.RCS else existing.transport,
                )
            } else {
                merged.add(m)
            }
        }

        merged.sortBy { it.timestampMs }
        val boundedLimit = limit.coerceIn(1, 200)
        val hasMore = merged.size > boundedLimit
        val slice = if (hasMore) {
            merged.takeLast(boundedLimit)
        } else {
            merged
        }
        return slice to hasMore
    }

    fun findThreadIdByAddress(address: String): Long? = findThreadIdByAddresses(listOf(address))

    fun findThreadIdByAddresses(addresses: List<String>): Long? {
        if (!hasReadSms() || addresses.isEmpty()) return null
        val targetNorms = addresses.map { normalizePhoneDigits(it) }.filter { it.isNotEmpty() }.toSet()
        if (targetNorms.isEmpty()) return null

        val canonical = loadCanonicalAddresses()
        val matchingRecipientIds = canonical.filterValues { normalizePhoneDigits(it) in targetNorms }.keys
        if (matchingRecipientIds.isNotEmpty()) {
            val convs = querySimpleConversations(200, canonical)
            for (c in convs) {
                val convNorms = c.addresses.map { normalizePhoneDigits(it) }.toSet()
                if (convNorms == targetNorms || (targetNorms.size == 1 && convNorms.size == 1 && convNorms.first() == targetNorms.first())) {
                    return c.threadId
                }
            }
        }

        if (targetNorms.size == 1) {
            val needle = targetNorms.first()
            runCatching {
                context.contentResolver.query(
                    Telephony.Sms.CONTENT_URI,
                    arrayOf(Telephony.Sms.THREAD_ID, Telephony.Sms.ADDRESS),
                    null,
                    null,
                    "${Telephony.Sms.DATE} DESC LIMIT 120",
                )?.use { c ->
                    val tidIdx = c.getColumnIndex(Telephony.Sms.THREAD_ID)
                    val addrIdx = c.getColumnIndex(Telephony.Sms.ADDRESS)
                    while (c.moveToNext()) {
                        val addr = if (addrIdx >= 0) c.getString(addrIdx) else null
                        if (!addr.isNullOrBlank() && normalizePhoneDigits(addr) == needle && tidIdx >= 0) {
                            return c.getLong(tidIdx)
                        }
                    }
                }
            }
        }
        return null
    }

    fun findThreadIdByRecentMessage(body: String, timestampMs: Long): Long? {
        if (!hasReadSms() || body.isBlank()) return null
        return runCatching {
            context.contentResolver.query(
                Telephony.Sms.CONTENT_URI,
                arrayOf(Telephony.Sms.THREAD_ID, Telephony.Sms.BODY, Telephony.Sms.DATE),
                "${Telephony.Sms.DATE} >= ? AND ${Telephony.Sms.DATE} <= ?",
                arrayOf((timestampMs - 30_000L).toString(), (timestampMs + 30_000L).toString()),
                "${Telephony.Sms.DATE} DESC LIMIT 20",
            )?.use { c ->
                val tidIdx = c.getColumnIndex(Telephony.Sms.THREAD_ID)
                val bodyIdx = c.getColumnIndex(Telephony.Sms.BODY)
                while (c.moveToNext()) {
                    val b = if (bodyIdx >= 0) c.getString(bodyIdx) else null
                    if (b == body && tidIdx >= 0) {
                        return@use c.getLong(tidIdx)
                    }
                }
                null
            }
        }.getOrNull()
    }

    fun isRecentPlainSmsMatch(threadId: Long?, body: String, timestampMs: Long): Boolean {
        if (!hasReadSms()) return false
        val selection = if (threadId != null) {
            "${Telephony.Sms.THREAD_ID} = ? AND ${Telephony.Sms.DATE} >= ? AND ${Telephony.Sms.DATE} <= ?"
        } else {
            "${Telephony.Sms.DATE} >= ? AND ${Telephony.Sms.DATE} <= ?"
        }
        val args = if (threadId != null) {
            arrayOf(threadId.toString(), (timestampMs - 20_000L).toString(), (timestampMs + 20_000L).toString())
        } else {
            arrayOf((timestampMs - 20_000L).toString(), (timestampMs + 20_000L).toString())
        }
        return runCatching {
            context.contentResolver.query(
                Telephony.Sms.CONTENT_URI,
                arrayOf(Telephony.Sms._ID, Telephony.Sms.BODY),
                selection,
                args,
                "${Telephony.Sms.DATE} DESC LIMIT 10",
            )?.use { c ->
                val bodyIdx = c.getColumnIndex(Telephony.Sms.BODY)
                while (c.moveToNext()) {
                    val b = if (bodyIdx >= 0) c.getString(bodyIdx) else null
                    if (b == body || body.isBlank()) return@use true
                }
                false
            } ?: false
        }.getOrDefault(false)
    }

    fun isRecentMmsMatch(threadId: Long?, timestampMs: Long): Boolean {
        if (!hasReadSms()) return false
        val secMin = (timestampMs - 20_000L) / 1000L
        val secMax = (timestampMs + 20_000L) / 1000L
        val selection = if (threadId != null) {
            "${Telephony.Mms.THREAD_ID} = ? AND ${Telephony.Mms.DATE} >= ? AND ${Telephony.Mms.DATE} <= ?"
        } else {
            "${Telephony.Mms.DATE} >= ? AND ${Telephony.Mms.DATE} <= ?"
        }
        val args = if (threadId != null) {
            arrayOf(threadId.toString(), secMin.toString(), secMax.toString())
        } else {
            arrayOf(secMin.toString(), secMax.toString())
        }
        return runCatching {
            context.contentResolver.query(
                Telephony.Mms.CONTENT_URI,
                arrayOf(Telephony.Mms._ID),
                selection,
                args,
                "${Telephony.Mms.DATE} DESC LIMIT 1",
            )?.use { c -> c.moveToFirst() } ?: false
        }.getOrDefault(false)
    }

    fun resolveAddressesForThread(threadKey: String): List<String> {
        SmsNotificationBridge.listMirroredConversations()
            .firstOrNull { it.threadKey == threadKey && it.addresses.isNotEmpty() }
            ?.let { return it.addresses }

        val threadId = parseThreadId(threadKey) ?: return emptyList()
        if (!hasReadSms()) return emptyList()
        val canonical = loadCanonicalAddresses()
        querySimpleConversations(200, canonical)
            .firstOrNull { it.threadId == threadId && it.addresses.isNotEmpty() }
            ?.let { return it.addresses }

        return runCatching {
            context.contentResolver.query(
                Telephony.Sms.CONTENT_URI,
                arrayOf(Telephony.Sms.ADDRESS),
                "${Telephony.Sms.THREAD_ID} = ?",
                arrayOf(threadId.toString()),
                "${Telephony.Sms.DATE} DESC LIMIT 1",
            )?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(Telephony.Sms.ADDRESS)
                    val addr = if (idx >= 0) c.getString(idx) else null
                    if (!addr.isNullOrBlank()) listOf(addr) else emptyList()
                } else {
                    emptyList()
                }
            } ?: emptyList()
        }.getOrDefault(emptyList())
    }

    private fun parseThreadId(threadKey: String): Long? =
        if (threadKey.startsWith("thread:")) threadKey.removePrefix("thread:").toLongOrNull() else null

    private data class SimpleConvRow(
        val threadId: Long,
        val dateMs: Long,
        val snippet: String,
        val unreadCount: Int,
        val addresses: List<String>,
    )

    private fun loadCanonicalAddresses(): Map<Long, String> {
        val out = HashMap<Long, String>()
        runCatching {
            context.contentResolver.query(
                Uri.parse("content://mms-sms/canonical-addresses"),
                arrayOf("_id", "address"),
                null,
                null,
                null,
            )?.use { c ->
                val idIdx = c.getColumnIndex("_id")
                val addrIdx = c.getColumnIndex("address")
                while (c.moveToNext()) {
                    if (idIdx < 0 || addrIdx < 0) continue
                    val id = c.getLong(idIdx)
                    val addr = c.getString(addrIdx)
                    if (!addr.isNullOrBlank()) out[id] = addr
                }
            }
        }
        return out
    }

    private fun querySimpleConversations(
        limit: Int,
        canonicalAddrs: Map<Long, String>,
    ): List<SimpleConvRow> {
        val rows = ArrayList<SimpleConvRow>()
        runCatching {
            context.contentResolver.query(
                Uri.parse("content://mms-sms/conversations?simple=true"),
                arrayOf("_id", "date", "recipient_ids", "snippet", "read"),
                null,
                null,
                "date DESC",
            )?.use { c ->
                val idIdx = c.getColumnIndex("_id")
                val dateIdx = c.getColumnIndex("date")
                val recipIdx = c.getColumnIndex("recipient_ids")
                val snipIdx = c.getColumnIndex("snippet")
                val readIdx = c.getColumnIndex("read")
                while (c.moveToNext() && rows.size < limit) {
                    if (idIdx < 0) continue
                    val tid = c.getLong(idIdx)
                    val rawDate = if (dateIdx >= 0) c.getLong(dateIdx) else 0L
                    val dateMs = if (rawDate in 1..9_999_999_999L) rawDate * 1000L else rawDate
                    val snippet = if (snipIdx >= 0) c.getString(snipIdx).orEmpty() else ""
                    val readVal = if (readIdx >= 0) c.getInt(readIdx) else 1
                    val recipStr = if (recipIdx >= 0) c.getString(recipIdx).orEmpty() else ""
                    val addrs = recipStr.split(' ')
                        .mapNotNull { it.trim().toLongOrNull() }
                        .mapNotNull { canonicalAddrs[it] }
                    rows.add(
                        SimpleConvRow(
                            threadId = tid,
                            dateMs = dateMs,
                            snippet = snippet,
                            unreadCount = if (readVal == 0) 1 else 0,
                            addresses = addrs,
                        ),
                    )
                }
            }
        }
        return rows
    }

    private fun querySmsGroupedConversations(limit: Int): List<SimpleConvRow> {
        val map = LinkedHashMap<Long, SimpleConvRow>()
        runCatching {
            context.contentResolver.query(
                Telephony.Sms.CONTENT_URI,
                arrayOf(
                    Telephony.Sms.THREAD_ID,
                    Telephony.Sms.ADDRESS,
                    Telephony.Sms.DATE,
                    Telephony.Sms.BODY,
                    Telephony.Sms.READ,
                ),
                null,
                null,
                "${Telephony.Sms.DATE} DESC",
            )?.use { c ->
                val tidIdx = c.getColumnIndex(Telephony.Sms.THREAD_ID)
                val addrIdx = c.getColumnIndex(Telephony.Sms.ADDRESS)
                val dateIdx = c.getColumnIndex(Telephony.Sms.DATE)
                val bodyIdx = c.getColumnIndex(Telephony.Sms.BODY)
                val readIdx = c.getColumnIndex(Telephony.Sms.READ)
                while (c.moveToNext() && map.size < limit) {
                    if (tidIdx < 0) continue
                    val tid = c.getLong(tidIdx)
                    if (map.containsKey(tid)) continue
                    val addr = if (addrIdx >= 0) c.getString(addrIdx) else null
                    val dateMs = if (dateIdx >= 0) c.getLong(dateIdx) else 0L
                    val body = if (bodyIdx >= 0) c.getString(bodyIdx).orEmpty() else ""
                    val readVal = if (readIdx >= 0) c.getInt(readIdx) else 1
                    map[tid] = SimpleConvRow(
                        threadId = tid,
                        dateMs = dateMs,
                        snippet = body,
                        unreadCount = if (readVal == 0) 1 else 0,
                        addresses = if (!addr.isNullOrBlank()) listOf(addr) else emptyList(),
                    )
                }
            }
        }
        return map.values.toList()
    }

    private fun querySmsForThread(
        threadId: Long,
        threadKey: String,
        limit: Int,
        beforeTsMs: Long?,
    ): List<SmsMessage> {
        val list = ArrayList<SmsMessage>()
        val sel = if (beforeTsMs != null) {
            "${Telephony.Sms.THREAD_ID} = ? AND ${Telephony.Sms.DATE} < ?"
        } else {
            "${Telephony.Sms.THREAD_ID} = ?"
        }
        val args = if (beforeTsMs != null) {
            arrayOf(threadId.toString(), beforeTsMs.toString())
        } else {
            arrayOf(threadId.toString())
        }
        runCatching {
            context.contentResolver.query(
                Telephony.Sms.CONTENT_URI,
                arrayOf(
                    Telephony.Sms._ID,
                    Telephony.Sms.ADDRESS,
                    Telephony.Sms.BODY,
                    Telephony.Sms.DATE,
                    Telephony.Sms.TYPE,
                ),
                sel,
                args,
                "${Telephony.Sms.DATE} DESC LIMIT ${limit.coerceIn(1, 200)}",
            )?.use { c ->
                val idIdx = c.getColumnIndex(Telephony.Sms._ID)
                val addrIdx = c.getColumnIndex(Telephony.Sms.ADDRESS)
                val bodyIdx = c.getColumnIndex(Telephony.Sms.BODY)
                val dateIdx = c.getColumnIndex(Telephony.Sms.DATE)
                val typeIdx = c.getColumnIndex(Telephony.Sms.TYPE)
                while (c.moveToNext()) {
                    val id = if (idIdx >= 0) c.getLong(idIdx) else 0L
                    val addr = if (addrIdx >= 0) c.getString(addrIdx) else null
                    val body = if (bodyIdx >= 0) c.getString(bodyIdx).orEmpty() else ""
                    val dateMs = if (dateIdx >= 0) c.getLong(dateIdx) else 0L
                    val type = if (typeIdx >= 0) c.getInt(typeIdx) else Telephony.Sms.MESSAGE_TYPE_INBOX
                    val isOutgoing = type != Telephony.Sms.MESSAGE_TYPE_INBOX
                    val senderName = if (isOutgoing) {
                        "You"
                    } else {
                        avatarHelper.lookupContactNameAndAddress(addr, null).first
                            ?: addr
                            ?: "Unknown"
                    }
                    list.add(
                        SmsMessage(
                            id = "sms-$id",
                            threadKey = threadKey,
                            senderName = senderName,
                            senderAddress = if (isOutgoing) null else addr,
                            isOutgoing = isOutgoing,
                            body = body,
                            timestampMs = dateMs,
                            transport = SmsTransport.SMS,
                        ),
                    )
                }
            }
        }
        return list
    }

    private fun queryMmsForThread(
        threadId: Long,
        threadKey: String,
        limit: Int,
        beforeTsMs: Long?,
    ): List<SmsMessage> {
        val list = ArrayList<SmsMessage>()
        val sel = if (beforeTsMs != null) {
            "${Telephony.Mms.THREAD_ID} = ? AND ${Telephony.Mms.DATE} < ?"
        } else {
            "${Telephony.Mms.THREAD_ID} = ?"
        }
        val args = if (beforeTsMs != null) {
            arrayOf(threadId.toString(), (beforeTsMs / 1000L).toString())
        } else {
            arrayOf(threadId.toString())
        }
        runCatching {
            context.contentResolver.query(
                Telephony.Mms.CONTENT_URI,
                arrayOf(Telephony.Mms._ID, Telephony.Mms.DATE, Telephony.Mms.MESSAGE_BOX),
                sel,
                args,
                "${Telephony.Mms.DATE} DESC LIMIT ${limit.coerceIn(1, 200)}",
            )?.use { c ->
                val idIdx = c.getColumnIndex(Telephony.Mms._ID)
                val dateIdx = c.getColumnIndex(Telephony.Mms.DATE)
                val boxIdx = c.getColumnIndex(Telephony.Mms.MESSAGE_BOX)
                while (c.moveToNext()) {
                    val mmsId = if (idIdx >= 0) c.getLong(idIdx) else continue
                    // Android MMS stores `date` in seconds, whereas SMS uses milliseconds.
                    val dateMs = (if (dateIdx >= 0) c.getLong(dateIdx) else 0L) * 1000L
                    val msgBox = if (boxIdx >= 0) c.getInt(boxIdx) else Telephony.Mms.MESSAGE_BOX_INBOX
                    val isOutgoing = msgBox != Telephony.Mms.MESSAGE_BOX_INBOX

                    val (body, attachments) = queryMmsParts(mmsId)
                    if (body.isBlank() && attachments.isEmpty()) continue

                    val senderAddr = if (isOutgoing) null else queryMmsSenderAddress(mmsId)
                    val senderName = if (isOutgoing) {
                        "You"
                    } else {
                        avatarHelper.lookupContactNameAndAddress(senderAddr, null).first
                            ?: senderAddr
                            ?: "Unknown"
                    }
                    list.add(
                        SmsMessage(
                            id = "mms-$mmsId",
                            threadKey = threadKey,
                            senderName = senderName,
                            senderAddress = senderAddr,
                            isOutgoing = isOutgoing,
                            body = body,
                            attachments = attachments,
                            timestampMs = dateMs,
                            transport = SmsTransport.MMS,
                        ),
                    )
                }
            }
        }
        return list
    }

    private fun queryMmsParts(mmsId: Long): Pair<String, List<SmsAttachmentInfo>> {
        val textParts = ArrayList<String>()
        val attachments = ArrayList<SmsAttachmentInfo>()
        runCatching {
            context.contentResolver.query(
                Uri.parse("content://mms/part"),
                arrayOf("_id", "ct", "text", "name", "cl"),
                "mid = ?",
                arrayOf(mmsId.toString()),
                null,
            )?.use { c ->
                val idIdx = c.getColumnIndex("_id")
                val ctIdx = c.getColumnIndex("ct")
                val textIdx = c.getColumnIndex("text")
                val nameIdx = c.getColumnIndex("name")
                val clIdx = c.getColumnIndex("cl")
                while (c.moveToNext()) {
                    val partId = if (idIdx >= 0) c.getString(idIdx) else null
                    val ct = if (ctIdx >= 0) c.getString(ctIdx).orEmpty() else ""
                    if (ct == "text/plain") {
                        val txt = if (textIdx >= 0) c.getString(textIdx) else null
                        if (!txt.isNullOrBlank()) textParts.add(txt)
                    } else if (ct.isNotBlank() && ct != "application/smil") {
                        val fileName = (if (clIdx >= 0) c.getString(clIdx) else null)
                            ?: (if (nameIdx >= 0) c.getString(nameIdx) else null)
                        val thumb = if (ct.startsWith("image/") && partId != null && attachments.size < 2) {
                            decodeMmsPartThumbnailBase64(partId)
                        } else {
                            null
                        }
                        attachments.add(
                            SmsAttachmentInfo(
                                partId = partId,
                                mimeType = ct,
                                fileName = fileName,
                                thumbnailBase64 = thumb,
                            ),
                        )
                    }
                }
            }
        }
        return textParts.joinToString("\n") to attachments
    }

    private fun decodeMmsPartThumbnailBase64(partId: String): String? {
        return runCatching {
            val partUri = Uri.parse("content://mms/part/$partId")
            val boundsOpts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            context.contentResolver.openInputStream(partUri)?.use {
                BitmapFactory.decodeStream(it, null, boundsOpts)
            }
            if (boundsOpts.outWidth <= 0 || boundsOpts.outHeight <= 0) return null
            val maxDim = max(boundsOpts.outWidth, boundsOpts.outHeight)
            var sampleSize = 1
            while (maxDim / sampleSize > 512) sampleSize *= 2

            val opts = BitmapFactory.Options().apply { inSampleSize = sampleSize }
            val bmp = context.contentResolver.openInputStream(partUri)?.use {
                BitmapFactory.decodeStream(it, null, opts)
            } ?: return null

            try {
                val scale = min(1f, 360f / max(bmp.width, bmp.height).toFloat())
                val scaled = if (scale < 1f) {
                    Bitmap.createScaledBitmap(
                        bmp,
                        (bmp.width * scale).toInt().coerceAtLeast(1),
                        (bmp.height * scale).toInt().coerceAtLeast(1),
                        true,
                    )
                } else {
                    bmp
                }
                try {
                    val baos = ByteArrayOutputStream()
                    scaled.compress(Bitmap.CompressFormat.JPEG, 78, baos)
                    val bytes = baos.toByteArray()
                    if (bytes.size > 24 * 1024) return null
                    Base64.encodeToString(bytes, Base64.NO_WRAP)
                } finally {
                    if (scaled !== bmp) scaled.recycle()
                }
            } finally {
                bmp.recycle()
            }
        }.getOrNull()
    }

    private fun queryMmsSenderAddress(mmsId: Long): String? {
        return runCatching {
            context.contentResolver.query(
                Uri.parse("content://mms/$mmsId/addr"),
                arrayOf("address", "type"),
                "type = 137",
                null,
                null,
            )?.use { c ->
                val addrIdx = c.getColumnIndex("address")
                while (c.moveToNext()) {
                    val addr = if (addrIdx >= 0) c.getString(addrIdx) else null
                    if (!addr.isNullOrBlank() && addr != "insert-address-token") {
                        return@use addr
                    }
                }
                null
            }
        }.getOrNull()
    }
}
