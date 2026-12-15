package com.gammagamma.armada.data

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import java.util.Locale

const val DOWNLOAD_TYPE_PRIMARY = "downloads_root"
const val DOWNLOAD_TYPE_ARMADA = "downloads_armada"
const val DOWNLOAD_TYPE_CUSTOM = "custom_tree"

private const val EXTERNAL_STORAGE_AUTHORITY = "com.android.externalstorage.documents"

sealed interface DownloadLocation {
    data object PrimaryDownloads : DownloadLocation
    data object DownloadsArmada : DownloadLocation
    data class CustomTree(
        val treeUriString: String,
        val displayLabel: String,
    ) : DownloadLocation
}

fun DownloadLocation.displayLabel(): String = when (this) {
    DownloadLocation.PrimaryDownloads -> "Downloads"
    DownloadLocation.DownloadsArmada -> "Downloads/Armada"
    is DownloadLocation.CustomTree -> displayLabel
}

fun decodeDownloadLocation(
    type: String?,
    treeUri: String?,
    treeLabel: String?,
): DownloadLocation = when (type) {
    DOWNLOAD_TYPE_PRIMARY -> DownloadLocation.PrimaryDownloads
    DOWNLOAD_TYPE_CUSTOM -> {
        if (!treeUri.isNullOrBlank()) {
            DownloadLocation.CustomTree(
                treeUriString = treeUri,
                displayLabel = treeLabel?.takeIf { it.isNotBlank() } ?: "Custom folder",
            )
        } else {
            DownloadLocation.DownloadsArmada
        }
    }
    else -> DownloadLocation.DownloadsArmada
}

fun formatTreeDocumentId(
    authority: String?,
    treeDocId: String?,
    queriedDisplayName: String?,
): String {
    if (authority == EXTERNAL_STORAGE_AUTHORITY && !treeDocId.isNullOrBlank()) {
        val colonIdx = treeDocId.indexOf(':')
        if (colonIdx >= 0) {
            val volume = treeDocId.substring(0, colonIdx)
            val relPath = treeDocId.substring(colonIdx + 1).trim('/')
            return if (volume.equals("primary", ignoreCase = true)) {
                when {
                    relPath.isEmpty() -> "Internal storage"
                    relPath.equals("Download", ignoreCase = true) -> "Downloads"
                    relPath.startsWith("Download/", ignoreCase = true) ->
                        "Downloads/" + relPath.substring("Download/".length)
                    else -> relPath
                }
            } else {
                if (relPath.isEmpty()) volume else "$volume/$relPath"
            }
        }
    }
    if (!queriedDisplayName.isNullOrBlank()) return queriedDisplayName
    if (!treeDocId.isNullOrBlank()) return treeDocId
    return "Custom folder"
}

fun resolveTreeDisplayLabel(context: Context, treeUri: Uri): String {
    val treeDocId = runCatching { DocumentsContract.getTreeDocumentId(treeUri) }.getOrNull()
    val queriedName = if (treeDocId != null) {
        runCatching {
            val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, treeDocId)
            context.contentResolver.query(
                docUri,
                arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                    if (idx >= 0 && !cursor.isNull(idx)) cursor.getString(idx) else null
                } else {
                    null
                }
            }
        }.getOrNull()
    } else {
        null
    }
    return formatTreeDocumentId(treeUri.authority, treeDocId, queriedName)
}

fun hasPersistedWritePermission(context: Context, treeUri: Uri): Boolean =
    context.contentResolver.persistedUriPermissions.any {
        it.uri == treeUri && it.isWritePermission
    }

/**
 * Resolves the exact MIME type for [fileName] when known, falling back to a wildcard MIME type
 * rather than `"application/octet-stream"` so ExternalStorageProvider does not append `.bin`.
 */
fun resolveSafMimeType(
    fileName: String,
    mimeLookup: (String) -> String? = ::defaultMimeLookup,
): String {
    val dotIdx = fileName.lastIndexOf('.')
    if (dotIdx > 0 && dotIdx < fileName.lastIndex) {
        val ext = fileName.substring(dotIdx + 1).lowercase(Locale.ROOT)
        mimeLookup(ext)?.takeIf { it.isNotBlank() }?.let { return it }
    }
    return "*/*"
}

private fun defaultMimeLookup(ext: String): String? =
    MimeTypeMap.getSingleton()?.getMimeTypeFromExtension(ext)
