package com.gammagamma.armada.data

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import com.gammagamma.armada.crypto.DeviceIdentity
import com.gammagamma.armada.crypto.IdentityStore
import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.store.PairedDeviceRecord
import com.gammagamma.armada.store.PairedDeviceStore
import com.gammagamma.armada.store.PeerAccessConfig
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.encodeToString
import java.util.UUID

private val Context.identityDataStore: DataStore<Preferences> by preferencesDataStore(name = "armada_identity")
private val Context.pairedDataStore: DataStore<Preferences> by preferencesDataStore(name = "armada_paired_devices")

class DataStoreIdentityStore(private val context: Context) : IdentityStore {
    private val keyDeviceId = stringPreferencesKey("device_id")
    private val keyCertPem = stringPreferencesKey("cert_pem")
    private val keyPrivatePem = stringPreferencesKey("key_pem")
    private val mutex = Mutex()

    override suspend fun loadOrCreate(): DeviceIdentity = mutex.withLock {
        val prefs = context.identityDataStore.data.first()
        val existingId = prefs[keyDeviceId]
        val existingCert = prefs[keyCertPem]
        val existingKey = prefs[keyPrivatePem]
        if (!existingId.isNullOrBlank() && !existingCert.isNullOrBlank() && !existingKey.isNullOrBlank()) {
            return@withLock DeviceIdentity.fromPem(existingId, existingCert, existingKey)
        }

        val deviceId = existingId?.takeIf { it.isNotBlank() } ?: UUID.randomUUID().toString()
        val generated = DeviceIdentity.generate(deviceId)
        context.identityDataStore.edit { mutable ->
            mutable[keyDeviceId] = generated.deviceId
            mutable[keyCertPem] = generated.certPem
            mutable[keyPrivatePem] = generated.keyPem
        }
        generated
    }
}

class DataStorePairedDeviceStore(private val context: Context) : PairedDeviceStore {
    private val keyDevicesJson = stringPreferencesKey("paired_devices_json")
    private val mutex = Mutex()
    private var loaded = false
    private val records = linkedMapOf<String, PairedDeviceRecord>()

    private suspend fun ensureLoadedLocked() {
        if (loaded) return
        val prefs = context.pairedDataStore.data.first()
        val raw = prefs[keyDevicesJson]
        if (!raw.isNullOrBlank()) {
            val list = runCatching { ArmadaJson.decodeFromString<List<PairedDeviceRecord>>(raw) }
                .getOrDefault(emptyList())
            for (rec in list) {
                records[rec.deviceId] = rec
            }
        }
        loaded = true
    }

    private suspend fun persistLocked() {
        val sorted = records.values.sortedBy { it.deviceId }
        val encoded = ArmadaJson.encodeToString(sorted)
        context.pairedDataStore.edit { mutable ->
            mutable[keyDevicesJson] = encoded
        }
    }

    override suspend fun get(deviceId: String): PairedDeviceRecord? = mutex.withLock {
        ensureLoadedLocked()
        records[deviceId]
    }

    override suspend fun getByFingerprint(fingerprint: String): PairedDeviceRecord? = mutex.withLock {
        ensureLoadedLocked()
        records.values.firstOrNull { it.certFingerprint.equals(fingerprint, ignoreCase = true) }
    }

    override suspend fun list(): List<PairedDeviceRecord> = mutex.withLock {
        ensureLoadedLocked()
        records.values.sortedWith(compareBy<PairedDeviceRecord> { it.deviceName }.thenBy { it.deviceId })
    }

    override suspend fun upsert(record: PairedDeviceRecord) {
        mutex.withLock {
            ensureLoadedLocked()
            records[record.deviceId] = record
            persistLocked()
        }
    }

    override suspend fun recordAddress(deviceId: String, addr: HostPort) {
        mutex.withLock {
            ensureLoadedLocked()
            val cur = records[deviceId] ?: return@withLock
            records[deviceId] = cur.withRecordedAddress(addr)
            persistLocked()
        }
    }

    override suspend fun recordTailscaleAddress(deviceId: String, addr: HostPort) {
        mutex.withLock {
            ensureLoadedLocked()
            val cur = records[deviceId] ?: return@withLock
            records[deviceId] = cur.withTailscaleAddress(addr)
            persistLocked()
        }
    }

    override suspend fun recordMetadata(
        deviceId: String,
        deviceName: String?,
        capabilities: List<String>?,
        formFactor: FormFactor?,
    ) {
        mutex.withLock {
            ensureLoadedLocked()
            val cur = records[deviceId] ?: return@withLock
            val next = cur.withMetadata(deviceName, capabilities, formFactor)
            if (next != cur) {
                records[deviceId] = next
                persistLocked()
            }
        }
    }

    override suspend fun updateAccessConfig(deviceId: String, config: PeerAccessConfig): PairedDeviceRecord =
        mutex.withLock {
            ensureLoadedLocked()
            val cur = records[deviceId] ?: throw IllegalStateException("device $deviceId is not paired")
            val next = cur.withAccessConfig(config)
            records[deviceId] = next
            persistLocked()
            next
        }

    override suspend fun remove(deviceId: String): PairedDeviceRecord? = mutex.withLock {
        ensureLoadedLocked()
        val removed = records.remove(deviceId)
        if (removed != null) {
            persistLocked()
        }
        removed
    }
}
