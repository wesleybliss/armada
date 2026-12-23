package com.gammagamma.armada.data

import android.content.Context
import android.os.Build
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import com.gammagamma.armada.store.MessageStorageMode
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

private val Context.settingsDataStore: DataStore<Preferences> by preferencesDataStore(name = "armada_settings")

fun defaultAndroidDeviceName(): String =
    Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android Device"

data class AndroidSettings(
    val deviceName: String = defaultAndroidDeviceName(),
    val messageStorage: MessageStorageMode = MessageStorageMode.EPHEMERAL,
    val notifyMessages: Boolean = true,
    val showMessagePreview: Boolean = true,
    val notifyTransfers: Boolean = true,
    val mirrorSmsNotifications: Boolean = true,
    val enableTailscale: Boolean = true,
    val allowPeerRelay: Boolean = true,
    val downloadLocation: DownloadLocation = DownloadLocation.DownloadsArmada,
)

class SettingsRepository(
    private val context: Context,
    private val defaultName: String = defaultAndroidDeviceName(),
    private val defaultMirrorSms: Boolean = true,
) {
    private val keyDeviceName = stringPreferencesKey("device_name")
    private val keyMessageStorage = stringPreferencesKey("message_storage")
    private val keyNotifyMessages = booleanPreferencesKey("notify_messages")
    private val keyShowMessagePreview = booleanPreferencesKey("show_message_preview")
    private val keyNotifyTransfers = booleanPreferencesKey("notify_transfers")
    private val keyMirrorSmsNotifications = booleanPreferencesKey("mirror_sms_notifications")
    private val keyMirrorSmsExplicit = booleanPreferencesKey("mirror_sms_explicit")
    private val keyEnableTailscale = booleanPreferencesKey("enable_tailscale")
    private val keyAllowPeerRelay = booleanPreferencesKey("allow_peer_relay")
    private val keyDownloadLocationType = stringPreferencesKey("download_location_type")
    private val keyDownloadTreeUri = stringPreferencesKey("download_tree_uri")
    private val keyDownloadTreeLabel = stringPreferencesKey("download_tree_label")

    val settingsFlow: Flow<AndroidSettings> = context.settingsDataStore.data.map { prefs ->
        fromPrefs(prefs)
    }

    suspend fun current(): AndroidSettings = fromPrefs(context.settingsDataStore.data.first())

    suspend fun setMirrorSmsNotifications(enabled: Boolean): AndroidSettings {
        var result = AndroidSettings(
            deviceName = defaultName,
            mirrorSmsNotifications = defaultMirrorSms,
        )
        context.settingsDataStore.edit { mutable ->
            val cur = fromPrefs(mutable)
            val next = cur.copy(mirrorSmsNotifications = enabled)
            mutable[keyMirrorSmsExplicit] = true
            mutable[keyMirrorSmsNotifications] = enabled
            result = next
        }
        return result
    }

    suspend fun update(transform: (AndroidSettings) -> AndroidSettings): AndroidSettings {
        var result = AndroidSettings(
            deviceName = defaultName,
            mirrorSmsNotifications = defaultMirrorSms,
        )
        context.settingsDataStore.edit { mutable ->
            val cur = fromPrefs(mutable)
            val next = transform(cur)
            mutable[keyDeviceName] = next.deviceName
            mutable[keyMessageStorage] = storageToString(next.messageStorage)
            mutable[keyNotifyMessages] = next.notifyMessages
            mutable[keyShowMessagePreview] = next.showMessagePreview
            mutable[keyNotifyTransfers] = next.notifyTransfers
            if (next.mirrorSmsNotifications != cur.mirrorSmsNotifications) {
                mutable[keyMirrorSmsExplicit] = true
            }
            mutable[keyMirrorSmsNotifications] = next.mirrorSmsNotifications
            mutable[keyEnableTailscale] = next.enableTailscale
            mutable[keyAllowPeerRelay] = next.allowPeerRelay
            when (val loc = next.downloadLocation) {
                DownloadLocation.PrimaryDownloads -> {
                    mutable[keyDownloadLocationType] = DOWNLOAD_TYPE_PRIMARY
                    mutable.remove(keyDownloadTreeUri)
                    mutable.remove(keyDownloadTreeLabel)
                }
                DownloadLocation.DownloadsArmada -> {
                    mutable[keyDownloadLocationType] = DOWNLOAD_TYPE_ARMADA
                    mutable.remove(keyDownloadTreeUri)
                    mutable.remove(keyDownloadTreeLabel)
                }
                is DownloadLocation.CustomTree -> {
                    mutable[keyDownloadLocationType] = DOWNLOAD_TYPE_CUSTOM
                    mutable[keyDownloadTreeUri] = loc.treeUriString
                    mutable[keyDownloadTreeLabel] = loc.displayLabel
                }
            }
            result = next
        }
        return result
    }

    private fun fromPrefs(prefs: Preferences): AndroidSettings {
        val explicitMirrorSms = prefs[keyMirrorSmsExplicit] ?: false
        val mirrorSms = if (!defaultMirrorSms && !explicitMirrorSms) {
            false
        } else {
            prefs[keyMirrorSmsNotifications] ?: defaultMirrorSms
        }
        return AndroidSettings(
            deviceName = prefs[keyDeviceName]?.takeIf { it.isNotBlank() } ?: defaultName,
            messageStorage = stringToStorage(prefs[keyMessageStorage]),
            notifyMessages = prefs[keyNotifyMessages] ?: true,
            showMessagePreview = prefs[keyShowMessagePreview] ?: true,
            notifyTransfers = prefs[keyNotifyTransfers] ?: true,
            mirrorSmsNotifications = mirrorSms,
            enableTailscale = prefs[keyEnableTailscale] ?: true,
            allowPeerRelay = prefs[keyAllowPeerRelay] ?: true,
            downloadLocation = decodeDownloadLocation(
                type = prefs[keyDownloadLocationType],
                treeUri = prefs[keyDownloadTreeUri],
                treeLabel = prefs[keyDownloadTreeLabel],
            ),
        )
    }

    private fun storageToString(mode: MessageStorageMode): String = when (mode) {
        MessageStorageMode.EPHEMERAL -> "ephemeral"
        MessageStorageMode.DATABASE -> "database"
    }

    private fun stringToStorage(raw: String?): MessageStorageMode = when (raw) {
        "database" -> MessageStorageMode.DATABASE
        else -> MessageStorageMode.EPHEMERAL
    }
}
