package com.gammagamma.armada

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class ShareLinkParserTest {
    @Test
    fun extractsBareUrlWithNullTitle() {
        val res = extractSharedLink("https://example.com/article?id=42")
        assertNotNull(res)
        assertEquals("https://example.com/article?id=42", res!!.url)
        assertNull(res.title)
    }

    @Test
    fun extractsUrlWithSubjectAndIgnoresSubjectEqualToUrl() {
        val withSubject = extractSharedLink(
            text = "https://example.com/post",
            subject = "Interesting Post",
        )
        assertEquals("https://example.com/post", withSubject!!.url)
        assertEquals("Interesting Post", withSubject.title)

        val duplicateSubject = extractSharedLink(
            text = "https://example.com/post/",
            subject = "https://example.com/post",
        )
        assertEquals("https://example.com/post/", duplicateSubject!!.url)
        assertNull(duplicateSubject.title)
    }

    @Test
    fun normalizesUppercaseScheme() {
        val res = extractSharedLink("HTTPS://Rust-Lang.org/learn")
        assertEquals("https://Rust-Lang.org/learn", res!!.url)
    }

    @Test
    fun extractsTitleFromNewlineOrSeparatorAroundUrl() {
        val newlineShare = extractSharedLink("Awesome Guide\nhttps://example.org/guide")
        assertEquals("https://example.org/guide", newlineShare!!.url)
        assertEquals("Awesome Guide", newlineShare.title)

        val dashShare = extractSharedLink("Breaking News — https://news.example.com/story")
        assertEquals("https://news.example.com/story", dashShare!!.url)
        assertEquals("Breaking News", dashShare.title)
    }

    @Test
    fun stripsTrailingProsePunctuationWhileKeepingBalancedWikipediaParens() {
        val prose = extractSharedLink("Check this out: https://example.com/foo, really cool!")
        assertEquals("https://example.com/foo", prose!!.url)
        assertEquals("Check this out really cool!", prose.title)

        val wiki = extractSharedLink("https://en.wikipedia.org/wiki/Rust_(programming_language)")
        assertEquals("https://en.wikipedia.org/wiki/Rust_(programming_language)", wiki!!.url)
        assertNull(wiki.title)

        val wrappedWiki = extractSharedLink("See (https://en.wikipedia.org/wiki/Rust_(programming_language)).")
        assertEquals("https://en.wikipedia.org/wiki/Rust_(programming_language)", wrappedWiki!!.url)
        assertEquals("See", wrappedWiki.title)

        val bareWrapped = extractSharedLink("(https://example.com/only)")
        assertEquals("https://example.com/only", bareWrapped!!.url)
        assertNull(bareWrapped.title)
    }

    @Test
    fun rejectsNonHttpSchemesAndPlainText() {
        assertNull(extractSharedLink(null))
        assertNull(extractSharedLink("   "))
        assertNull(extractSharedLink("Just a normal text message without links"))
        assertNull(extractSharedLink("file:///etc/passwd"))
        assertNull(extractSharedLink("javascript:alert(1)"))
        assertNull(extractSharedLink("ftp://example.com/archive.tar.gz"))
    }

    @Test
    fun skipsInvalidUrlMatchAndFindsNextValidOne() {
        val res = extractSharedLink("Broken https:// followed by https://localhost:8080/ok")
        assertNotNull(res)
        assertEquals("https://localhost:8080/ok", res!!.url)
        assertEquals("Broken https:// followed by", res.title)
    }

    @Test
    fun supportsLocalhostIpv4AndIpv6Urls() {
        assertEquals("http://localhost:3000/app", extractSharedLink("http://localhost:3000/app")?.url)
        assertEquals("http://192.168.1.10/status", extractSharedLink("http://192.168.1.10/status")?.url)
        assertEquals("https://[::1]:8443/v6", extractSharedLink("https://[::1]:8443/v6")?.url)
    }
}
