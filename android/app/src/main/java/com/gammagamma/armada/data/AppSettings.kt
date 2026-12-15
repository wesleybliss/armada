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
)

class SettingsRepository(
    private val context: Context,
    private val defaultName: String = defaultAndroidDeviceName(),
) {
    private val keyDeviceName = stringPreferencesKey("device_name")
    private val keyMessageStorage = stringPreferencesKey("message_storage")
    private val keyNotifyMessages = booleanPreferencesKey("notify_messages")
    private val keyShowMessagePreview = booleanPreferencesKey("show_message_preview")
    private val keyNotifyTransfers = booleanPreferencesKey("notify_transfers")

    val settingsFlow: Flow<AndroidSettings> = context.settingsDataStore.data.map { prefs ->
        fromPrefs(prefs)
    }

    suspend fun current(): AndroidSettings = fromPrefs(context.settingsDataStore.data.first())

    suspend fun update(transform: (AndroidSettings) -> AndroidSettings): AndroidSettings {
        var result = AndroidSettings(deviceName = defaultName)
        context.settingsDataStore.edit { mutable ->
            val cur = fromPrefs(mutable)
            val next = transform(cur)
            mutable[keyDeviceName] = next.deviceName
            mutable[keyMessageStorage] = storageToString(next.messageStorage)
            mutable[keyNotifyMessages] = next.notifyMessages
            mutable[keyShowMessagePreview] = next.showMessagePreview
            mutable[keyNotifyTransfers] = next.notifyTransfers
            result = next
        }
        return result
    }

    private fun fromPrefs(prefs: Preferences): AndroidSettings = AndroidSettings(
        deviceName = prefs[keyDeviceName]?.takeIf { it.isNotBlank() } ?: defaultName,
        messageStorage = stringToStorage(prefs[keyMessageStorage]),
        notifyMessages = prefs[keyNotifyMessages] ?: true,
        showMessagePreview = prefs[keyShowMessagePreview] ?: true,
        notifyTransfers = prefs[keyNotifyTransfers] ?: true,
    )

    private fun storageToString(mode: MessageStorageMode): String = when (mode) {
        MessageStorageMode.EPHEMERAL -> "ephemeral"
        MessageStorageMode.DATABASE -> "database"
    }

    private fun stringToStorage(raw: String?): MessageStorageMode = when (raw) {
        "database" -> MessageStorageMode.DATABASE
        else -> MessageStorageMode.EPHEMERAL
    }
}
