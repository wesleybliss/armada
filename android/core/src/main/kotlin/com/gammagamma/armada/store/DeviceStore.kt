package com.gammagamma.armada.store

import com.gammagamma.armada.crypto.atomicWrite
import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.normalizeCapabilities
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
    val capabilities: List<String>? = null,
    @SerialName("form_factor") val formFactor: FormFactor? = null,
    @SerialName("access_methods") val accessMethods: List<AccessMethod> = emptyList(),
    @SerialName("preferred_access_method_id") val preferredAccessMethodId: String? = null,
    @SerialName("allow_auto_lan") val allowAutoLan: Boolean = true,
    @SerialName("allow_auto_tailscale") val allowAutoTailscale: Boolean = true,
    @SerialName("allow_auto_relay") val allowAutoRelay: Boolean = true,
) {
    fun accessConfig(): PeerAccessConfig = PeerAccessConfig(
        accessMethods = accessMethods,
        preferredAccessMethodId = preferredAccessMethodId,
        allowAutoLan = allowAutoLan,
        allowAutoTailscale = allowAutoTailscale,
        allowAutoRelay = allowAutoRelay,
    )

    fun withAccessConfig(config: PeerAccessConfig): PairedDeviceRecord = copy(
        accessMethods = config.accessMethods,
        preferredAccessMethodId = config.preferredAccessMethodId,
        allowAutoLan = config.allowAutoLan,
        allowAutoTailscale = config.allowAutoTailscale,
        allowAutoRelay = config.allowAutoRelay,
    )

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

    fun withMetadata(
        deviceName: String? = null,
        capabilities: List<String>? = null,
        formFactor: FormFactor? = null,
    ): PairedDeviceRecord {
        val nextName = deviceName?.takeIf { it.isNotEmpty() } ?: this.deviceName
        val nextCaps = capabilities?.let { normalizeCapabilities(it) } ?: this.capabilities
        val nextForm = formFactor?.normalizedOrNull() ?: this.formFactor?.normalizedOrNull()
        return copy(
            deviceName = nextName,
            capabilities = nextCaps,
            formFactor = nextForm,
        )
    }
}

interface PairedDeviceStore {
    suspend fun get(deviceId: String): PairedDeviceRecord?
    suspend fun getByFingerprint(fingerprint: String): PairedDeviceRecord?
    suspend fun list(): List<PairedDeviceRecord>
    suspend fun isPaired(deviceId: String): Boolean = get(deviceId) != null
    suspend fun upsert(record: PairedDeviceRecord)
    suspend fun recordAddress(deviceId: String, addr: HostPort)
    suspend fun recordTailscaleAddress(deviceId: String, addr: HostPort)
    suspend fun recordMetadata(
        deviceId: String,
        deviceName: String?,
        capabilities: List<String>?,
        formFactor: FormFactor?,
    )
    suspend fun updateAccessConfig(deviceId: String, config: PeerAccessConfig): PairedDeviceRecord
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
