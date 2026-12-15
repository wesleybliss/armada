package com.gammagamma.armada.data

import org.junit.Assert.assertEquals
import org.junit.Test

class DownloadLocationTest {
    @Test
    fun decodeDownloadLocationDefaultsAndPresets() {
        assertEquals(
            DownloadLocation.DownloadsArmada,
            decodeDownloadLocation(null, null, null),
        )
        assertEquals(
            DownloadLocation.DownloadsArmada,
            decodeDownloadLocation("unknown_value", null, null),
        )
        assertEquals(
            DownloadLocation.DownloadsArmada,
            decodeDownloadLocation(DOWNLOAD_TYPE_ARMADA, null, null),
        )
        assertEquals(
            DownloadLocation.PrimaryDownloads,
            decodeDownloadLocation(DOWNLOAD_TYPE_PRIMARY, null, null),
        )
    }

    @Test
    fun decodeDownloadLocationCustomTree() {
        assertEquals(
            DownloadLocation.CustomTree(
                treeUriString = "content://com.android.externalstorage.documents/tree/primary%3ADocuments",
                displayLabel = "Documents",
            ),
            decodeDownloadLocation(
                DOWNLOAD_TYPE_CUSTOM,
                "content://com.android.externalstorage.documents/tree/primary%3ADocuments",
                "Documents",
            ),
        )
        assertEquals(
            DownloadLocation.DownloadsArmada,
            decodeDownloadLocation(DOWNLOAD_TYPE_CUSTOM, null, "Documents"),
        )
        assertEquals(
            DownloadLocation.DownloadsArmada,
            decodeDownloadLocation(DOWNLOAD_TYPE_CUSTOM, "   ", "Documents"),
        )
        assertEquals(
            DownloadLocation.CustomTree(
                treeUriString = "content://example/tree/1",
                displayLabel = "Custom folder",
            ),
            decodeDownloadLocation(DOWNLOAD_TYPE_CUSTOM, "content://example/tree/1", "  "),
        )
    }

    @Test
    fun displayLabelMatchesVariant() {
        assertEquals("Downloads", DownloadLocation.PrimaryDownloads.displayLabel())
        assertEquals("Downloads/Armada", DownloadLocation.DownloadsArmada.displayLabel())
        assertEquals(
            "Documents/Work",
            DownloadLocation.CustomTree("content://example/tree/1", "Documents/Work").displayLabel(),
        )
    }

    @Test
    fun formatTreeDocumentIdFormatsExternalAndFallbackNames() {
        val extAuth = "com.android.externalstorage.documents"
        assertEquals("Documents/Work", formatTreeDocumentId(extAuth, "primary:Documents/Work", null))
        assertEquals("Downloads", formatTreeDocumentId(extAuth, "primary:Download", null))
        assertEquals("Downloads/Armada", formatTreeDocumentId(extAuth, "primary:Download/Armada", null))
        assertEquals("Downloads/My Sub", formatTreeDocumentId(extAuth, "primary:Download/My Sub", null))
        assertEquals("Internal storage", formatTreeDocumentId(extAuth, "primary:", null))
        assertEquals("1234-5678/Transfers", formatTreeDocumentId(extAuth, "1234-5678:Transfers", null))
        assertEquals("1234-5678", formatTreeDocumentId(extAuth, "1234-5678:", null))

        assertEquals(
            "Shared Drive",
            formatTreeDocumentId("com.example.provider", "doc-42", "Shared Drive"),
        )
        assertEquals(
            "doc-42",
            formatTreeDocumentId("com.example.provider", "doc-42", null),
        )
        assertEquals(
            "Custom folder",
            formatTreeDocumentId(null, null, null),
        )
    }

    @Test
    fun resolveSafMimeTypeUsesLookupAndWildcardFallback() {
        val fakeMimeMap = mapOf(
            "jpg" to "image/jpeg",
            "gz" to "application/gzip",
        )
        val lookup: (String) -> String? = { ext -> fakeMimeMap[ext] }

        assertEquals("image/jpeg", resolveSafMimeType("photo.JPG", lookup))
        assertEquals("application/gzip", resolveSafMimeType("archive.tar.gz", lookup))
        assertEquals("*/*", resolveSafMimeType("main.rs", lookup))
        assertEquals("*/*", resolveSafMimeType("Makefile", lookup))
        assertEquals("*/*", resolveSafMimeType(".gitignore", lookup))
    }
}
