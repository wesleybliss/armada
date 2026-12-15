package com.gammagamma.armada.sms

import android.graphics.Typeface
import android.text.Spanned
import android.text.style.StrikethroughSpan
import android.text.style.StyleSpan
import android.text.style.TypefaceSpan
import android.text.style.URLSpan
import android.text.style.UnderlineSpan
import com.gammagamma.armada.protocol.SmsStyleKind
import com.gammagamma.armada.protocol.SmsStyleSpan
import java.security.MessageDigest

private val KNOWN_SMS_PACKAGES = setOf(
    "com.google.android.apps.messaging",
    "com.samsung.android.messaging",
    "com.android.messaging",
    "com.android.mms",
    "org.lineageos.jelly",
    "com.oneplus.mms",
    "com.sonyericsson.conversations",
    "com.htc.sense.mms",
    "com.lge.message",
    "com.motorola.messaging",
    "org.smssecure.smssecure",
    "com.simplemobiletools.smsmessenger",
    "org.fossify.messages",
    "com.moez.QKSMS",
    "dev.octoshrimpy.quik",
    "xyz.klinker.messenger",
)

fun isKnownSmsPackage(packageName: String, defaultSmsPackage: String?): Boolean {
    if (packageName.isBlank()) return false
    if (!defaultSmsPackage.isNullOrBlank() && packageName == defaultSmsPackage) return true
    return packageName in KNOWN_SMS_PACKAGES
}

/**
 * Normalizes a phone number or address to its trailing up-to-10 digits when numeric,
 * or lowercased trimmed string for alphanumeric senders / shortcodes.
 */
fun normalizePhoneDigits(raw: String): String {
    val trimmed = raw.trim().removePrefix("tel:")
    val digits = buildString {
        for (ch in trimmed) {
            if (ch.isDigit()) append(ch)
        }
    }
    if (digits.isEmpty()) return trimmed.lowercase()
    return if (digits.length > 10) digits.takeLast(10) else digits
}

fun looksLikePhoneAddress(raw: String?): Boolean {
    if (raw.isNullOrBlank()) return false
    val cleaned = raw.trim().removePrefix("tel:")
    if (cleaned.isEmpty()) return false
    var digitCount = 0
    for (ch in cleaned) {
        if (ch.isDigit()) {
            digitCount += 1
        } else if (ch !in "+-() .") {
            return false
        }
    }
    return digitCount >= 3
}

fun sha256ShortHex(input: String, length: Int = 16): String {
    val digest = MessageDigest.getInstance("SHA-256").digest(input.toByteArray(Charsets.UTF_8))
    return digest.joinToString("") { "%02x".format(it) }.take(length)
}

fun sha256HexBytes(bytes: ByteArray, length: Int = 16): String {
    val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
    return digest.joinToString("") { "%02x".format(it) }.take(length)
}

fun truncatePreview(text: String, maxChars: Int = 140): String {
    val singleLine = text.replace('\n', ' ').replace('\r', ' ').trim()
    if (singleLine.length <= maxChars) return singleLine
    val cpCount = singleLine.codePointCount(0, singleLine.length)
    if (cpCount <= maxChars) return singleLine
    val cut = singleLine.offsetByCodePoints(0, maxChars)
    return singleLine.substring(0, cut) + "…"
}

fun utf16RangeToCodePointSpan(
    raw: String,
    utf16Start: Int,
    utf16End: Int,
    style: SmsStyleKind,
    url: String? = null,
): SmsStyleSpan? {
    val start = utf16Start.coerceIn(0, raw.length)
    val end = utf16End.coerceIn(0, raw.length)
    if (start >= end) return null
    val cpStart = raw.codePointCount(0, start)
    val cpEnd = raw.codePointCount(0, end)
    if (cpStart >= cpEnd) return null
    return SmsStyleSpan(cpStart, cpEnd, style, url)
}

/**
 * Extracts formatting spans from an Android [CharSequence], converting UTF-16 character offsets
 * to Unicode scalar (code-point) indices so Rust and Linux UI render emoji-safe rich text.
 */
fun extractRichSpans(cs: CharSequence?): List<SmsStyleSpan> {
    if (cs !is Spanned || cs.isEmpty()) return emptyList()
    val raw = cs.toString()
    val spans = cs.getSpans(0, cs.length, Any::class.java) ?: return emptyList()
    val out = ArrayList<SmsStyleSpan>(spans.size)

    for (span in spans) {
        val utf16Start = cs.getSpanStart(span)
        val utf16End = cs.getSpanEnd(span)

        when (span) {
            is StyleSpan -> {
                when (span.style) {
                    Typeface.BOLD -> utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.BOLD)?.let(out::add)
                    Typeface.ITALIC -> utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.ITALIC)?.let(out::add)
                    Typeface.BOLD_ITALIC -> {
                        utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.BOLD)?.let(out::add)
                        utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.ITALIC)?.let(out::add)
                    }
                }
            }
            is UnderlineSpan -> utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.UNDERLINE)?.let(out::add)
            is StrikethroughSpan -> utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.STRIKETHROUGH)?.let(out::add)
            is TypefaceSpan -> {
                if (span.family.equals("monospace", ignoreCase = true)) {
                    utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.MONOSPACE)?.let(out::add)
                }
            }
            is URLSpan -> {
                val url = span.url?.takeIf { it.isNotBlank() }
                if (url != null) {
                    utf16RangeToCodePointSpan(raw, utf16Start, utf16End, SmsStyleKind.LINK, url)?.let(out::add)
                }
            }
        }
    }
    return out.distinct()
}
