package com.gammagamma.armada.store

import com.gammagamma.armada.crypto.atomicWrite
import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.tailscale.isTailscaleHost
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import java.io.File

const val MAX_KNOWN_ADDRESSES = 5

@Serializable
data class PairedDeviceRecord(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    @SerialName("cert_fingerprint") val certFingerprint: String,
    @SerialName("known_addresses") val knownAddresses: List<HostPort> = emptyList(),
    @SerialName("paired_at_ms") val pairedAtMs: Long,
    @SerialName("last_seen_ms") val lastSeenMs: Long? = null,
    @SerialName("tailscale_address") val tailscaleAddress: HostPort? = null,
) {
    fun withRecordedAddress(addr: HostPort): PairedDeviceRecord {
        val updated = listOf(addr) + knownAddresses.filterNot { it == addr }
        return copy(
            knownAddresses = updated.take(MAX_KNOWN_ADDRESSES),
            lastSeenMs = System.currentTimeMillis(),
            tailscaleAddress = if (isTailscaleHost(addr.host)) addr else tailscaleAddress,
        )
    }

    fun withTailscaleAddress(addr: HostPort): PairedDeviceRecord = copy(
        tailscaleAddress = addr,
        lastSeenMs = System.currentTimeMillis(),
    )
}

interface PairedDeviceStore {
    suspend fun get(deviceId: String): PairedDeviceRecord?
    suspend fun list(): List<PairedDeviceRecord>
    suspend fun isPaired(deviceId: String): Boolean = get(deviceId) != null
    suspend fun upsert(record: PairedDeviceRecord)
    suspend fun recordAddress(deviceId: String, addr: HostPort)
    suspend fun recordTailscaleAddress(deviceId: String, addr: HostPort)
    suspend fun remove(deviceId: String): PairedDeviceRecord?
}

@Serializable
private data class StoreFile(
    val devices: List<PairedDeviceRecord> = emptyList(),
)

class AtomicFilePairedDeviceStore(private val dataDir: File) : PairedDeviceStore {
    private val file = File(dataDir, "paired_devices.json")
    private val mutex = Mutex()
    private var loaded = false
    private val records = linkedMapOf<String, PairedDeviceRecord>()

    private fun ensureLoadedLocked() {
        if (loaded) return
        dataDir.mkdirs()
        if (file.exists()) {
            val parsed = ArmadaJson.decodeFromString<StoreFile>(file.readText(Charsets.UTF_8))
            for (d in parsed.devices) {
                records[d.deviceId] = d
            }
        }
        loaded = true
    }

    private fun persistLocked() {
        val sorted = records.values.sortedBy { it.deviceId }
        val json = ArmadaJson.encodeToString(StoreFile(sorted))
        atomicWrite(file, json.toByteArray(Charsets.UTF_8), false)
    }

    override suspend fun get(deviceId: String): PairedDeviceRecord? = mutex.withLock {
        ensureLoadedLocked()
        records[deviceId]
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

    override suspend fun remove(deviceId: String): PairedDeviceRecord? = mutex.withLock {
        ensureLoadedLocked()
        val removed = records.remove(deviceId)
        if (removed != null) {
            persistLocked()
        }
        removed
    }
}
