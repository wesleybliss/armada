package com.gammagamma.armada.sms

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.net.Uri
import android.provider.ContactsContract
import android.util.Base64
import android.util.LruCache
import androidx.core.content.ContextCompat
import androidx.core.graphics.drawable.IconCompat
import java.io.ByteArrayOutputStream
import kotlin.math.min

data class EncodedAvatar(
    val hash: String,
    val base64: String,
    val byteSize: Int,
)

class SmsAvatarHelper(private val context: Context) {
    private val cache = LruCache<String, EncodedAvatar>(64)

    fun hasReadContacts(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.READ_CONTACTS) ==
            PackageManager.PERMISSION_GRANTED

    fun fromIconCompat(icon: IconCompat?): EncodedAvatar? {
        if (icon == null) return null
        return runCatching {
            val drawable = icon.loadDrawable(context) ?: return null
            encodeDrawable(drawable)
        }.getOrNull()
    }

    fun fromBitmap(bitmap: Bitmap?, targetSize: Int = 96): EncodedAvatar? {
        if (bitmap == null || bitmap.width <= 0 || bitmap.height <= 0) return null
        return encodeBitmap(bitmap, targetSize)
    }

    fun lookupContactPhotoByAddress(address: String?, targetSize: Int = 96): EncodedAvatar? {
        if (address.isNullOrBlank() || !hasReadContacts()) return null
        val norm = normalizePhoneDigits(address)
        val cacheKey = "addr:$targetSize:$norm"
        cache.get(cacheKey)?.let { return it }

        val lookupUri = Uri.withAppendedPath(
            ContactsContract.PhoneLookup.CONTENT_FILTER_URI,
            Uri.encode(address),
        )
        var contactId: Long? = null
        var photoUriStr: String? = null
        runCatching {
            context.contentResolver.query(
                lookupUri,
                arrayOf(
                    ContactsContract.PhoneLookup._ID,
                    ContactsContract.PhoneLookup.PHOTO_THUMBNAIL_URI,
                    ContactsContract.PhoneLookup.PHOTO_URI,
                ),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idIdx = cursor.getColumnIndex(ContactsContract.PhoneLookup._ID)
                    if (idIdx >= 0) contactId = cursor.getLong(idIdx)
                    val thumbIdx = cursor.getColumnIndex(ContactsContract.PhoneLookup.PHOTO_THUMBNAIL_URI)
                    val photoIdx = cursor.getColumnIndex(ContactsContract.PhoneLookup.PHOTO_URI)
                    photoUriStr = (if (thumbIdx >= 0) cursor.getString(thumbIdx) else null)
                        ?: (if (photoIdx >= 0) cursor.getString(photoIdx) else null)
                }
            }
        }

        val encoded = loadFromContactOrUri(contactId, photoUriStr, targetSize)
        if (encoded != null) {
            cache.put(cacheKey, encoded)
        }
        return encoded
    }

    fun lookupContactNameAndAddress(
        addressHint: String?,
        personUri: String?,
    ): Pair<String?, String?> {
        if (!hasReadContacts()) return null to addressHint
        var resolvedName: String? = null
        var resolvedAddr: String? = addressHint

        if (!personUri.isNullOrBlank()) {
            if (personUri.startsWith("tel:")) {
                resolvedAddr = personUri.removePrefix("tel:")
            } else if (personUri.startsWith("content://")) {
                runCatching {
                    val uri = Uri.parse(personUri)
                    context.contentResolver.query(
                        uri,
                        arrayOf(ContactsContract.Contacts._ID, ContactsContract.Contacts.DISPLAY_NAME),
                        null,
                        null,
                        null,
                    )?.use { c ->
                        if (c.moveToFirst()) {
                            val idIdx = c.getColumnIndex(ContactsContract.Contacts._ID)
                            val nameIdx = c.getColumnIndex(ContactsContract.Contacts.DISPLAY_NAME)
                            if (nameIdx >= 0) resolvedName = c.getString(nameIdx)
                            val cid = if (idIdx >= 0) c.getLong(idIdx) else -1L
                            if (cid > 0 && resolvedAddr.isNullOrBlank()) {
                                resolvedAddr = queryPrimaryPhone(cid)
                            }
                        }
                    }
                }
            }
        }

        if (!resolvedAddr.isNullOrBlank() && resolvedName.isNullOrBlank()) {
            val lookupUri = Uri.withAppendedPath(
                ContactsContract.PhoneLookup.CONTENT_FILTER_URI,
                Uri.encode(resolvedAddr),
            )
            runCatching {
                context.contentResolver.query(
                    lookupUri,
                    arrayOf(ContactsContract.PhoneLookup.DISPLAY_NAME),
                    null,
                    null,
                    null,
                )?.use { c ->
                    if (c.moveToFirst()) {
                        val idx = c.getColumnIndex(ContactsContract.PhoneLookup.DISPLAY_NAME)
                        if (idx >= 0) resolvedName = c.getString(idx)
                    }
                }
            }
        }
        return resolvedName to resolvedAddr
    }

    private fun queryPrimaryPhone(contactId: Long): String? {
        return runCatching {
            context.contentResolver.query(
                ContactsContract.CommonDataKinds.Phone.CONTENT_URI,
                arrayOf(ContactsContract.CommonDataKinds.Phone.NUMBER),
                "${ContactsContract.CommonDataKinds.Phone.CONTACT_ID} = ?",
                arrayOf(contactId.toString()),
                null,
            )?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(ContactsContract.CommonDataKinds.Phone.NUMBER)
                    if (idx >= 0) c.getString(idx) else null
                } else {
                    null
                }
            }
        }.getOrNull()
    }

    private fun loadFromContactOrUri(
        contactId: Long?,
        photoUriStr: String?,
        targetSize: Int,
    ): EncodedAvatar? {
        if (!photoUriStr.isNullOrBlank()) {
            val bmp = runCatching {
                context.contentResolver.openInputStream(Uri.parse(photoUriStr))?.use { stream ->
                    BitmapFactory.decodeStream(stream)
                }
            }.getOrNull()
            if (bmp != null) {
                val res = encodeBitmap(bmp, targetSize)
                bmp.recycle()
                if (res != null) return res
            }
        }
        if (contactId != null && contactId > 0) {
            val contactUri = Uri.withAppendedPath(
                ContactsContract.Contacts.CONTENT_URI,
                contactId.toString(),
            )
            val bmp = runCatching {
                ContactsContract.Contacts.openContactPhotoInputStream(
                    context.contentResolver,
                    contactUri,
                    false,
                )?.use { BitmapFactory.decodeStream(it) }
            }.getOrNull()
            if (bmp != null) {
                val res = encodeBitmap(bmp, targetSize)
                bmp.recycle()
                if (res != null) return res
            }
        }
        return null
    }

    private fun encodeDrawable(drawable: Drawable, targetSize: Int = 96): EncodedAvatar? {
        if (drawable is BitmapDrawable && drawable.bitmap != null) {
            return encodeBitmap(drawable.bitmap, targetSize)
        }
        val w = drawable.intrinsicWidth.coerceAtLeast(targetSize)
        val h = drawable.intrinsicHeight.coerceAtLeast(targetSize)
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        return try {
            val canvas = Canvas(bmp)
            drawable.setBounds(0, 0, canvas.width, canvas.height)
            drawable.draw(canvas)
            encodeBitmap(bmp, targetSize)
        } finally {
            bmp.recycle()
        }
    }

    private fun encodeBitmap(src: Bitmap, targetSize: Int): EncodedAvatar? {
        val side = min(src.width, src.height)
        if (side <= 0) return null
        val x = (src.width - side) / 2
        val y = (src.height - side) / 2
        val cropped = if (x == 0 && y == 0 && src.width == src.height) {
            src
        } else {
            Bitmap.createBitmap(src, x, y, side, side)
        }
        val scaled = if (cropped.width == targetSize && cropped.height == targetSize) {
            cropped
        } else {
            Bitmap.createScaledBitmap(cropped, targetSize, targetSize, true)
        }
        return try {
            val pngOut = ByteArrayOutputStream()
            scaled.compress(Bitmap.CompressFormat.PNG, 100, pngOut)
            var bytes = pngOut.toByteArray()
            if (bytes.size > 48 * 1024) {
                val jpgOut = ByteArrayOutputStream()
                scaled.compress(Bitmap.CompressFormat.JPEG, 85, jpgOut)
                bytes = jpgOut.toByteArray()
            }
            if (bytes.size > 96 * 1024) {
                return null
            }
            val hash = sha256HexBytes(bytes, 16)
            val b64 = Base64.encodeToString(bytes, Base64.NO_WRAP)
            EncodedAvatar(hash = hash, base64 = b64, byteSize = bytes.size)
        } finally {
            if (scaled !== cropped && scaled !== src) scaled.recycle()
            if (cropped !== src) cropped.recycle()
        }
    }
}
