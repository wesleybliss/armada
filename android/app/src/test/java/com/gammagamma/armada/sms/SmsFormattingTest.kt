package com.gammagamma.armada.sms

import com.gammagamma.armada.protocol.SmsStyleKind
import com.gammagamma.armada.protocol.SmsStyleSpan
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SmsFormattingTest {
    @Test
    fun normalizePhoneDigitsHandlesInternationalAndFormattedNumbers() {
        assertEquals("5551234567", normalizePhoneDigits("+1 (555) 123-4567"))
        assertEquals("5551234567", normalizePhoneDigits("tel:+1-555-123-4567"))
        assertEquals("5551234567", normalizePhoneDigits("555.123.4567"))
        assertEquals("4420794609", normalizePhoneDigits("+44 20 7946 09"))
        assertEquals("google", normalizePhoneDigits("Google"))
    }

    @Test
    fun isKnownSmsPackageRecognizesDefaultAndMajorClients() {
        assertTrue(isKnownSmsPackage("com.google.android.apps.messaging", null))
        assertTrue(isKnownSmsPackage("com.samsung.android.messaging", null))
        assertTrue(isKnownSmsPackage("com.custom.sms", "com.custom.sms"))
        assertFalse(isKnownSmsPackage("com.whatsapp", "com.google.android.apps.messaging"))
        assertFalse(isKnownSmsPackage("", "com.google.android.apps.messaging"))
    }

    @Test
    fun looksLikePhoneAddressFiltersNonNumericNames() {
        assertTrue(looksLikePhoneAddress("+1 555-0100"))
        assertTrue(looksLikePhoneAddress("tel:+15551234567"))
        assertFalse(looksLikePhoneAddress("Alice"))
        assertFalse(looksLikePhoneAddress("Mom 12"))
    }

    @Test
    fun utf16RangeToCodePointSpanConvertsSurrogatePairsCorrectly() {
        // Surrogate-pair emoji "👋" takes 2 UTF-16 code units, 1 code point.
        // "👋 bold link" -> '👋'(0..2 utf16, 0..1 cp), ' '(2..3 utf16, 1..2 cp), "bold"(3..7 utf16, 2..6 cp)
        val raw = "👋 bold link"
        assertEquals(
            SmsStyleSpan(start = 2, end = 6, style = SmsStyleKind.BOLD),
            utf16RangeToCodePointSpan(raw, 3, 7, SmsStyleKind.BOLD),
        )
        assertEquals(
            SmsStyleSpan(start = 7, end = 11, style = SmsStyleKind.LINK, url = "https://example.com"),
            utf16RangeToCodePointSpan(raw, 8, 12, SmsStyleKind.LINK, "https://example.com"),
        )
        assertNull(utf16RangeToCodePointSpan(raw, 5, 5, SmsStyleKind.ITALIC))
        assertEquals(
            SmsStyleSpan(start = 0, end = 11, style = SmsStyleKind.UNDERLINE),
            utf16RangeToCodePointSpan(raw, -5, 999, SmsStyleKind.UNDERLINE),
        )
    }

    @Test
    fun extractRichSpansHandlesPlainAndNullCharSequences() {
        assertEquals(emptyList<SmsStyleSpan>(), extractRichSpans(null))
        assertEquals(emptyList<SmsStyleSpan>(), extractRichSpans("plain text"))
    }
}
