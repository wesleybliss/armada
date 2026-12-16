package com.gammagamma.armada

import com.gammagamma.armada.protocol.normalizeShareTitle
import com.gammagamma.armada.protocol.validateAndNormalizeShareUrl

data class SharedLink(
    val url: String,
    val title: String?,
    val rawText: String,
)

private val SHARE_URL_REGEX = Regex("(?i)https?://[^\\s<>\"]+")
private val TITLE_TRIM_CHARS = charArrayOf('—', '–', '-', ':', '|', '"', '\'', '“', '”')

private fun matchesExtractedUrl(candidate: String, extractedUrl: String): Boolean {
    val normalized = validateAndNormalizeShareUrl(candidate) ?: return false
    return normalized.trimEnd('/').equals(extractedUrl.trimEnd('/'), ignoreCase = true)
}

private fun cleanDerivedTitle(raw: String, extractedUrl: String): String? {
    val trimmed = raw.trim { it.isWhitespace() || it in TITLE_TRIM_CHARS }
    if (trimmed.isEmpty() || !trimmed.any { it.isLetterOrDigit() }) return null
    val normalized = normalizeShareTitle(trimmed) ?: return null
    if (matchesExtractedUrl(normalized, extractedUrl)) return null
    return normalized
}

fun extractSharedLink(text: String?, subject: String? = null): SharedLink? {
    if (text.isNullOrBlank()) return null

    var matchedStart = -1
    var matchedEnd = -1
    var normalizedUrl: String? = null

    for (match in SHARE_URL_REGEX.findAll(text)) {
        val start = match.range.first
        var end = match.range.last + 1
        while (end > start) {
            val candidate = text.substring(start, end)
            val last = candidate.last()
            val shouldStrip = when (last) {
                '.', ',', ';', ':', '!', '?', '\'', '"' -> true
                ')' -> candidate.count { it == ')' } > candidate.count { it == '(' }
                ']' -> candidate.count { it == ']' } > candidate.count { it == '[' }
                '}' -> candidate.count { it == '}' } > candidate.count { it == '{' }
                else -> false
            }
            if (shouldStrip) {
                end--
            } else {
                break
            }
        }
        val candidate = text.substring(start, end)
        val valid = validateAndNormalizeShareUrl(candidate)
        if (valid != null) {
            matchedStart = start
            matchedEnd = end
            normalizedUrl = valid
            break
        }
    }

    val url = normalizedUrl ?: return null

    val fromSubject = normalizeShareTitle(subject)?.takeUnless { matchesExtractedUrl(it, url) }
    val title = fromSubject ?: run {
        val before = text.substring(0, matchedStart).trim().trimEnd { it.isWhitespace() || it in TITLE_TRIM_CHARS }
        val after = text.substring(matchedEnd).trim().trimStart { it.isWhitespace() || it in TITLE_TRIM_CHARS || it == ',' || it == ';' }
        val joined = if (before.endsWith('(') && after.startsWith(')')) {
            val b = before.dropLast(1).trim()
            val a = after.drop(1).trim()
            listOf(b, a).filter { it.isNotEmpty() && it.any(Char::isLetterOrDigit) }.joinToString(" ")
        } else {
            listOf(before, after).filter { it.isNotEmpty() && it.any(Char::isLetterOrDigit) }.joinToString(" ")
        }
        cleanDerivedTitle(joined, url)
    }

    return SharedLink(
        url = url,
        title = title,
        rawText = text,
    )
}
