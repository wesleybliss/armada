package com.gammagamma.armada.manager

import com.gammagamma.armada.battery.BatteryProvider
import com.gammagamma.armada.battery.StaticBatteryProvider
import com.gammagamma.armada.crypto.DeviceIdentity
import com.gammagamma.armada.crypto.IdentityStore
import com.gammagamma.armada.crypto.computeSas
import com.gammagamma.armada.discovery.DiscoveryEvent
import com.gammagamma.armada.discovery.DiscoverySource
import com.gammagamma.armada.discovery.MdnsDiscoveryProvider
import com.gammagamma.armada.discovery.NoopMdnsProvider
import com.gammagamma.armada.discovery.UdpDiscoveryEngine
import com.gammagamma.armada.protocol.BatteryState
import com.gammagamma.armada.protocol.BatteryStatusPayload
import com.gammagamma.armada.protocol.CapabilitiesUpdatedPayload
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.ControlMessage
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.ErrorPayload
import com.gammagamma.armada.protocol.FileAcceptPayload
import com.gammagamma.armada.protocol.FileCancelPayload
import com.gammagamma.armada.protocol.FileCompletePayload
import com.gammagamma.armada.protocol.FileOfferItem
import com.gammagamma.armada.protocol.FileOfferPayload
import com.gammagamma.armada.protocol.FileProgressPayload
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.FrameCodec
import com.gammagamma.armada.protocol.HelloPayload
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.PairRequestPayload
import com.gammagamma.armada.protocol.PairResponsePayload
import com.gammagamma.armada.protocol.PingPayload
import com.gammagamma.armada.protocol.PongPayload
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.protocol.ShareUrlPayload
import com.gammagamma.armada.protocol.SharedUrlRecord
import com.gammagamma.armada.protocol.SmsConversationsRequestPayload
import com.gammagamma.armada.protocol.SmsConversationsResponsePayload
import com.gammagamma.armada.protocol.SmsMessagesRequestPayload
import com.gammagamma.armada.protocol.SmsMessagesResponsePayload
import com.gammagamma.armada.protocol.SmsNotificationDismissedPayload
import com.gammagamma.armada.protocol.SmsNotificationPayload
import com.gammagamma.armada.protocol.SmsReplyPayload
import com.gammagamma.armada.protocol.SmsReplyResultPayload
import com.gammagamma.armada.protocol.TextMessagePayload
import com.gammagamma.armada.protocol.UnpairPayload
import com.gammagamma.armada.protocol.defaultCapabilitiesFor
import com.gammagamma.armada.protocol.isValidMessageText
import com.gammagamma.armada.protocol.isValidSmsReplyText
import com.gammagamma.armada.protocol.normalizeCapabilities
import com.gammagamma.armada.protocol.normalizeShareTitle
import com.gammagamma.armada.protocol.supportsSms
import com.gammagamma.armada.protocol.validateAndNormalizeShareUrl
import com.gammagamma.armada.store.InMemoryMessageStore
import com.gammagamma.armada.store.MessageStore
import com.gammagamma.armada.store.PairedDeviceRecord
import com.gammagamma.armada.store.PairedDeviceStore
import com.gammagamma.armada.tailscale.ConnectionTransport
import com.gammagamma.armada.tailscale.NoopTailscaleProvider
import com.gammagamma.armada.tailscale.TailscaleProvider
import com.gammagamma.armada.tailscale.TailscaleSnapshot
import com.gammagamma.armada.tailscale.TailscaleStatus
import com.gammagamma.armada.tailscale.isTailscaleHost
import com.gammagamma.armada.tailscale.parseNumericIp
import com.gammagamma.armada.tailscale.isTailscaleIp
import com.gammagamma.armada.tailscale.resolveConnectTarget
import com.gammagamma.armada.tailscale.sortCandidateAddresses
import com.gammagamma.armada.transfer.DataStreamIo
import com.gammagamma.armada.transfer.FileInputSource
import com.gammagamma.armada.transfer.FileOutputSink
import com.gammagamma.armada.transfer.TransferRegistry
import com.gammagamma.armada.transfer.TransferSnapshot
import com.gammagamma.armada.transfer.TransferStatus
import com.gammagamma.armada.transfer.sanitizeFilename
import com.gammagamma.armada.transport.ArmadaTlsContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.SSLSocket
import kotlin.math.min
import kotlin.random.Random

data class ArmadaConfig(
    val deviceName: String,
    val deviceType: DeviceType = DeviceType.ANDROID,
    val capabilities: List<String> = defaultCapabilitiesFor(deviceType),
    val formFactor: FormFactor? = null,
    val tcpPort: Int = ProtocolConstants.DEFAULT_TCP_PORT,
    val udpPort: Int = ProtocolConstants.DEFAULT_UDP_PORT,
    val enableUdp: Boolean = true,
    val udpBroadcastIntervalMs: Long = 20_000L,
    val udpUnicastTargets: List<HostPort> = emptyList(),
    val heartbeatIntervalMs: Long = 10_000L,
    val baseBackoffMs: Long = 1_000L,
    val maxBackoffMs: Long = 30_000L,
    val transferIdleTimeoutMs: Long = 20_000L,
    val discoveryStaleTimeoutMs: Long = 75_000L,
    val mdnsLostGraceMs: Long = 5_000L,
    val enableTailscale: Boolean = true,
    val tailscaleProbeIntervalMs: Long = 30_000L,
    val tailscalePollIntervalMs: Long = 30_000L,
    val lanUpgradeCooldownMs: Long = 15_000L,
)

@Serializable
data class LocalInfo(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    @SerialName("tcp_port") val tcpPort: Int,
    @SerialName("udp_port") val udpPort: Int?,
    @SerialName("cert_fingerprint") val certFingerprint: String,
    @SerialName("spki_fingerprint") val spkiFingerprint: String,
    @SerialName("tailscale") val tailscale: TailscaleStatus = TailscaleStatus(),
    val capabilities: List<String> = emptyList(),
    @SerialName("form_factor") val formFactor: FormFactor? = null,
)

@Serializable
data class PendingPairInfo(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    @SerialName("verification_code") val verificationCode: String,
    @SerialName("cert_fingerprint") val certFingerprint: String,
    val incoming: Boolean,
    @SerialName("form_factor") val formFactor: FormFactor? = null,
)

@Serializable
data class PeerSnapshot(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_name") val deviceName: String,
    @SerialName("device_type") val deviceType: DeviceType,
    val capabilities: List<String>? = null,
    @SerialName("form_factor") val formFactor: FormFactor? = null,
    val paired: Boolean,
    val state: ConnectionState,
    @SerialName("known_addresses") val knownAddresses: List<HostPort>,
    @SerialName("discovered_addrs") val discoveredAddrs: List<HostPort>,
    @SerialName("cert_fingerprint") val certFingerprint: String?,
    val battery: BatteryState?,
    @SerialName("pending_pairing") val pendingPairing: PendingPairInfo?,
    @SerialName("tailscale_address") val tailscaleAddress: HostPort? = null,
    @SerialName("active_address") val activeAddress: HostPort? = null,
    @SerialName("active_transport") val activeTransport: ConnectionTransport? = null,
) {
    fun supportsSms(): Boolean = supportsSms(deviceType, capabilities)
}

@Serializable
enum class MessageDirection {
    @SerialName("incoming")
    INCOMING,
    @SerialName("outgoing")
    OUTGOING,
}

@Serializable
data class MessageRecord(
    val id: String,
    @SerialName("device_id") val deviceId: String,
    val direction: MessageDirection,
    val text: String,
    @SerialName("timestamp_ms") val timestampMs: Long,
)

@Serializable
data class ArmadaSnapshot(
    @SerialName("local_info") val localInfo: LocalInfo? = null,
    val peers: List<PeerSnapshot> = emptyList(),
    val transfers: List<TransferSnapshot> = emptyList(),
    @SerialName("pending_pair_requests") val pendingPairRequests: List<PendingPairInfo> = emptyList(),
    val messages: List<MessageRecord> = emptyList(),
)

sealed interface ArmadaEvent {
    data class DiscoveryFound(
        val deviceId: String,
        val deviceName: String,
        val deviceType: DeviceType,
        val addr: HostPort,
        val source: DiscoverySource,
        val capabilities: List<String>? = null,
        val formFactor: FormFactor? = null,
    ) : ArmadaEvent

    data class DiscoveryLost(
        val deviceId: String,
        val source: DiscoverySource,
    ) : ArmadaEvent

    data class PeerStateChanged(
        val deviceId: String,
        val state: ConnectionState,
    ) : ArmadaEvent

    data class PairingRequested(
        val deviceId: String,
        val deviceName: String,
        val deviceType: DeviceType,
        val verificationCode: String,
        val certFingerprint: String,
        val formFactor: FormFactor? = null,
    ) : ArmadaEvent

    data class Paired(
        val deviceId: String,
        val deviceName: String,
        val deviceType: DeviceType,
        val certFingerprint: String,
    ) : ArmadaEvent

    data class PairingRejected(
        val deviceId: String,
        val reason: String?,
    ) : ArmadaEvent

    data class Unpaired(
        val deviceId: String,
        val reason: String?,
    ) : ArmadaEvent

    data class BatteryUpdated(
        val deviceId: String,
        val battery: BatteryState,
    ) : ArmadaEvent

    data class TransferOffered(val transfer: TransferSnapshot) : ArmadaEvent
    data class TransferProgress(val transfer: TransferSnapshot) : ArmadaEvent
    data class TransferCompleted(val transfer: TransferSnapshot) : ArmadaEvent
    data class TransferCancelled(val transfer: TransferSnapshot) : ArmadaEvent
    data class TransferFailed(val transfer: TransferSnapshot) : ArmadaEvent
    data class MessageReceived(val message: MessageRecord) : ArmadaEvent
    data class MessageSent(val message: MessageRecord) : ArmadaEvent
    data class UrlShared(val share: SharedUrlRecord) : ArmadaEvent
    data class UrlSent(val share: SharedUrlRecord) : ArmadaEvent
    data class SmsNotificationReceived(val deviceId: String, val notification: SmsNotificationPayload) : ArmadaEvent
    data class SmsNotificationDismissed(val deviceId: String, val dismissed: SmsNotificationDismissedPayload) : ArmadaEvent
    data class SmsReplyRequested(val deviceId: String, val request: SmsReplyPayload) : ArmadaEvent
    data class SmsReplyResult(val deviceId: String, val result: SmsReplyResultPayload) : ArmadaEvent
    data class SmsConversationsRequested(val deviceId: String, val request: SmsConversationsRequestPayload) : ArmadaEvent
    data class SmsConversationsReceived(val deviceId: String, val response: SmsConversationsResponsePayload) : ArmadaEvent
    data class SmsMessagesRequested(val deviceId: String, val request: SmsMessagesRequestPayload) : ArmadaEvent
    data class SmsMessagesReceived(val deviceId: String, val response: SmsMessagesResponsePayload) : ArmadaEvent
    data class SecurityError(
        val deviceId: String?,
        val addr: HostPort?,
        val code: String,
        val message: String,
    ) : ArmadaEvent
    data class TailscaleStatusChanged(val status: TailscaleStatus) : ArmadaEvent
    data class CapabilitiesUpdated(
        val deviceId: String,
        val capabilities: List<String>,
        val formFactor: FormFactor? = null,
    ) : ArmadaEvent
}

private class ActiveConnHandle(
    val connId: Long,
    val isOutbound: Boolean,
    val remoteListenAddr: HostPort,
    val transport: ConnectionTransport,
    val tlsPeerFp: String,
    val supportsCapabilitiesUpdate: Boolean,
    val socket: SSLSocket,
    val outboundChannel: Channel<ControlMessage>,
    val closed: AtomicBoolean,
    val probeDeadlineMs: AtomicLong,
    val probeTrigger: Channel<Unit>,
) {
    fun closeNow() {
        if (closed.compareAndSet(false, true)) {
            outboundChannel.close()
            probeTrigger.close()
            runCatching { socket.close() }
        }
    }
}

private class PeerRuntime(
    val deviceId: String,
    var deviceName: String,
    var deviceType: DeviceType,
    var capabilities: List<String>? = null,
    var formFactor: FormFactor? = null,
    var state: ConnectionState = ConnectionState.DISCONNECTED,
    val discoveredAddrs: MutableList<HostPort> = mutableListOf(),
    var tailscaleAddress: HostPort? = null,
    var certFingerprint: String? = null,
    var battery: BatteryState? = null,
    var pendingPairing: PendingPairInfo? = null,
    var keyMismatchBlocked: Boolean = false,
    var activeConn: ActiveConnHandle? = null,
    val reconnectWake: Channel<Unit> = Channel(Channel.CONFLATED),
    var mdnsActive: Boolean = false,
    var lastMdnsSeenMs: Long = 0L,
    var lastMdnsLostMs: Long = 0L,
    var lastUdpSeenMs: Long = 0L,
    var lastTailscaleSeenMs: Long = 0L,
    var lastDiscoverySeenMs: Long = 0L,
    var lastLanUpgradeMs: Long = 0L,
) {
    fun pushDiscoveredAddr(addr: HostPort) {
        discoveredAddrs.removeAll { it == addr }
        val lan = discoveredAddrs.filter { !isTailscaleHost(it.host) }.toMutableList()
        val ts = discoveredAddrs.filter { isTailscaleHost(it.host) }.toMutableList()
        if (isTailscaleHost(addr.host)) {
            tailscaleAddress = addr
            ts.add(0, addr)
        } else {
            lan.add(0, addr)
        }
        if (ts.isNotEmpty() && lan.size > 4) {
            while (lan.size > 4) lan.removeAt(lan.size - 1)
        }
        val merged = (lan + ts).take(5)
        discoveredAddrs.clear()
        discoveredAddrs.addAll(merged)
    }

    fun recordDiscovery(source: DiscoverySource, nowMs: Long) {
        lastDiscoverySeenMs = nowMs
        when (source) {
            DiscoverySource.MDNS -> {
                mdnsActive = true
                lastMdnsSeenMs = nowMs
                lastMdnsLostMs = 0L
            }
            DiscoverySource.UDP -> {
                lastUdpSeenMs = nowMs
            }
            DiscoverySource.TAILSCALE -> {
                lastTailscaleSeenMs = nowMs
            }
        }
    }

    fun recordMdnsLost(nowMs: Long) {
        mdnsActive = false
        lastMdnsLostMs = nowMs
    }

    fun isDiscoveryFresh(nowMs: Long, staleTimeoutMs: Long, mdnsLostGraceMs: Long): Boolean {
        val effectiveGraceMs = min(mdnsLostGraceMs, staleTimeoutMs)
        if (mdnsActive) return true
        if (lastUdpSeenMs > 0L && (nowMs - lastUdpSeenMs) < staleTimeoutMs) return true
        if (lastTailscaleSeenMs > 0L && (nowMs - lastTailscaleSeenMs) < staleTimeoutMs) return true
        if (lastMdnsLostMs > 0L && effectiveGraceMs > 0L && (nowMs - lastMdnsLostMs) < effectiveGraceMs) {
            return true
        }
        return false
    }

    fun primaryDiscoverySource(): DiscoverySource =
        if (mdnsActive || (lastMdnsSeenMs > 0L && lastMdnsSeenMs >= lastUdpSeenMs && lastMdnsSeenMs >= lastTailscaleSeenMs)) {
            DiscoverySource.MDNS
        } else if (lastTailscaleSeenMs > lastUdpSeenMs) {
            DiscoverySource.TAILSCALE
        } else {
            DiscoverySource.UDP
        }
}

class ArmadaManager(
    private val config: ArmadaConfig,
    private val identityStore: IdentityStore,
    private val pairedStore: PairedDeviceStore,
    private val outputSink: FileOutputSink,
    private val mdnsProvider: MdnsDiscoveryProvider = NoopMdnsProvider,
    private val batteryProvider: BatteryProvider = StaticBatteryProvider(),
    messageStore: MessageStore = InMemoryMessageStore(),
    private val tailscaleProvider: TailscaleProvider = NoopTailscaleProvider,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private lateinit var identity: DeviceIdentity
    private lateinit var tlsCtx: ArmadaTlsContext
    private var serverSocket: SSLServerSocket? = null
    private var udpEngine: UdpDiscoveryEngine? = null
    private var actualTcpPort: Int = 0
    private var actualUdpPort: Int? = null

    private val transfers = TransferRegistry()
    private val peersMutex = Mutex()
    private val peers = linkedMapOf<String, PeerRuntime>()
    private val reconnectActive = ConcurrentHashMap.newKeySet<String>()
    private val nextConnId = AtomicLong(1L)
    private val started = AtomicBoolean(false)
    private val stopped = AtomicBoolean(false)

    @Volatile
    private var currentDeviceName: String = config.deviceName

    @Volatile
    private var currentCapabilities: List<String> = normalizeCapabilities(config.capabilities)

    private val currentFormFactor: FormFactor? = config.formFactor?.normalizedOrNull()

    @Volatile
    private var enableTailscale: Boolean = config.enableTailscale

    @Volatile
    private var currentTailscaleSnapshot: TailscaleSnapshot = TailscaleSnapshot()

    @Volatile
    private var currentTailscaleTargets: List<HostPort> = emptyList()

    private val tailscaleRefreshChannel = Channel<Unit>(Channel.CONFLATED)
    private val tailscaleRefreshMutex = Mutex()

    private val messagesMutex = Mutex()
    private var currentMessageStore: MessageStore = messageStore

    private val _events = MutableSharedFlow<ArmadaEvent>(extraBufferCapacity = 512)
    val events: SharedFlow<ArmadaEvent> = _events.asSharedFlow()

    private val _snapshot = MutableStateFlow(ArmadaSnapshot())
    val snapshot: StateFlow<ArmadaSnapshot> = _snapshot.asStateFlow()

    suspend fun start() {
        if (!started.compareAndSet(false, true)) return
        identity = identityStore.loadOrCreate()
        tlsCtx = ArmadaTlsContext(identity)

        val srv = tlsCtx.createServerSocket(config.tcpPort)
        serverSocket = srv
        actualTcpPort = srv.localPort

        val initialPaired = pairedStore.list()
        peersMutex.withLock {
            for (rec in initialPaired) {
                peers[rec.deviceId] = PeerRuntime(
                    deviceId = rec.deviceId,
                    deviceName = rec.deviceName,
                    deviceType = rec.deviceType,
                    capabilities = rec.capabilities?.let { normalizeCapabilities(it) },
                    formFactor = rec.formFactor?.normalizedOrNull(),
                    state = ConnectionState.RECONNECTING,
                    tailscaleAddress = rec.tailscaleAddress,
                    certFingerprint = rec.certFingerprint,
                )
            }
        }

        tailscaleProvider.start {
            tailscaleRefreshChannel.trySend(Unit)
        }
        val initialTsSnap = if (enableTailscale) {
            runCatching { tailscaleProvider.query() }.getOrDefault(TailscaleSnapshot())
        } else {
            TailscaleSnapshot()
        }
        currentTailscaleSnapshot = initialTsSnap
        currentTailscaleTargets = computeTailscaleUdpTargets(initialTsSnap, initialPaired)

        if (config.enableUdp) {
            val engine = UdpDiscoveryEngine(
                deviceId = identity.deviceId,
                deviceName = currentDeviceName,
                deviceType = config.deviceType,
                tcpPort = actualTcpPort,
                udpPort = config.udpPort,
                fpPrefix = identity.fpPrefix(),
                broadcastIntervalMs = config.udpBroadcastIntervalMs,
                unicastTargets = config.udpUnicastTargets,
                tailscaleProbeIntervalMs = minOf(config.tailscaleProbeIntervalMs, config.tailscalePollIntervalMs),
                tailscaleTargetsProvider = { currentTailscaleTargets },
                capabilitiesProvider = { currentCapabilities },
                formFactor = currentFormFactor,
            ) { evt ->
                scope.launch { handleDiscoveryEvent(evt) }
            }
            engine.start(scope)
            udpEngine = engine
            actualUdpPort = engine.localPort
        }

        mdnsProvider.start(
            deviceId = identity.deviceId,
            deviceName = currentDeviceName,
            deviceType = config.deviceType,
            tcpPort = actualTcpPort,
            fpPrefix = identity.fpPrefix(),
            capabilities = currentCapabilities,
            formFactor = currentFormFactor,
        ) { evt ->
            scope.launch { handleDiscoveryEvent(evt) }
        }

        // TCP accept loop
        scope.launch(Dispatchers.IO) {
            while (isActive && !stopped.get() && !srv.isClosed) {
                try {
                    val client = srv.accept() as SSLSocket
                    launch(Dispatchers.IO) {
                        handleInboundSocket(client)
                    }
                } catch (_: Throwable) {
                    if (srv.isClosed || stopped.get()) break
                    delay(100)
                }
            }
        }

        // Battery updates broadcaster
        scope.launch {
            var first = true
            batteryProvider.state.collect { state ->
                if (first) {
                    first = false
                    return@collect
                }
                broadcastBatteryState(state)
            }
        }

        // Periodic stale unpaired discovery sweeper
        val positiveWindowMs = listOf(config.discoveryStaleTimeoutMs, config.mdnsLostGraceMs)
            .filter { it > 0L }
            .minOrNull() ?: 5_000L
        val sweepIntervalMs = min(5_000L, maxOf(50L, positiveWindowMs / 2L))
        scope.launch {
            while (isActive && !stopped.get()) {
                delay(sweepIntervalMs)
                if (stopped.get()) break
                sweepStaleUnpairedPeers()
            }
        }

        // Tailscale status & peer target monitor
        val tsPollMs = maxOf(200L, config.tailscalePollIntervalMs)
        scope.launch(Dispatchers.IO) {
            while (isActive && !stopped.get()) {
                val res = kotlinx.coroutines.withTimeoutOrNull(tsPollMs) {
                    tailscaleRefreshChannel.receiveCatching()
                }
                if (res?.isClosed == true || !isActive || stopped.get()) break
                refreshTailscaleState()
            }
        }

        refreshSnapshot()

        for (rec in initialPaired) {
            spawnReconnectLoop(rec.deviceId)
        }
    }

    fun localInfo(): LocalInfo = LocalInfo(
        deviceId = identity.deviceId,
        deviceName = currentDeviceName,
        deviceType = config.deviceType,
        capabilities = currentCapabilities,
        formFactor = currentFormFactor,
        tcpPort = actualTcpPort,
        udpPort = actualUdpPort,
        certFingerprint = identity.certFingerprint,
        spkiFingerprint = identity.spkiFingerprint,
        tailscale = tailscaleStatus(),
    )

    fun tailscaleStatus(): TailscaleStatus = currentTailscaleSnapshot.toStatus(enableTailscale)

    suspend fun setTailscaleEnabled(enabled: Boolean) {
        if (enableTailscale == enabled) return
        enableTailscale = enabled
        if (!started.get()) return
        if (!enabled) {
            currentTailscaleTargets = emptyList()
            currentTailscaleSnapshot = TailscaleSnapshot()
            val toClose = peersMutex.withLock {
                peers.values.mapNotNull { p ->
                    p.activeConn?.takeIf { !it.closed.get() && it.transport == ConnectionTransport.TAILSCALE }
                }
            }
            for (conn in toClose) {
                conn.closeNow()
            }
            val status = TailscaleStatus(enabled = false)
            emit(ArmadaEvent.TailscaleStatusChanged(status))
            refreshSnapshot()
        } else {
            emit(ArmadaEvent.TailscaleStatusChanged(tailscaleStatus()))
            refreshSnapshot()
            refreshTailscaleState()
        }
    }

    private fun computeTailscaleUdpTargets(
        snap: TailscaleSnapshot,
        paired: List<PairedDeviceRecord>,
    ): List<HostPort> {
        if (!enableTailscale) return emptyList()
        val targets = snap.effectiveProbeTargets(ProtocolConstants.DEFAULT_UDP_PORT).toMutableList()
        if (snap.available && config.udpPort != 0) {
            for (rec in paired) {
                val tsAddr = rec.tailscaleAddress ?: continue
                if (isTailscaleHost(tsAddr.host)) {
                    val probe = HostPort(tsAddr.host, ProtocolConstants.DEFAULT_UDP_PORT)
                    if (!targets.contains(probe)) {
                        targets.add(probe)
                    }
                }
            }
        }
        return targets
    }

    private suspend fun refreshTailscaleState() {
        tailscaleRefreshMutex.withLock {
            if (!enableTailscale) {
                val prevAvailable = currentTailscaleSnapshot.available
                if (prevAvailable || currentTailscaleTargets.isNotEmpty()) {
                    currentTailscaleTargets = emptyList()
                    currentTailscaleSnapshot = TailscaleSnapshot()
                    emit(ArmadaEvent.TailscaleStatusChanged(TailscaleStatus(enabled = false)))
                    refreshSnapshot()
                }
                return@withLock
            }

            val newSnap = runCatching { tailscaleProvider.query() }.getOrDefault(TailscaleSnapshot())
            val prevSnap = currentTailscaleSnapshot
            val prevStatus = prevSnap.toStatus(true)
            val newStatus = newSnap.toStatus(true)

            val paired = pairedStore.list()
            val targets = computeTailscaleUdpTargets(newSnap, paired)
            val prevTargets = computeTailscaleUdpTargets(prevSnap, paired)

            currentTailscaleSnapshot = newSnap
            currentTailscaleTargets = targets

            if (newStatus != prevStatus) {
                emit(ArmadaEvent.TailscaleStatusChanged(newStatus))
                refreshSnapshot()
            }

            val newlyAvailable = newSnap.available && !prevSnap.available
            val ipChanged = newSnap.selfIp != prevSnap.selfIp && newSnap.available
            val targetsChanged = targets != prevTargets && targets.isNotEmpty()
            if (newlyAvailable || ipChanged || targetsChanged) {
                udpEngine?.triggerTailscaleProbe()
                val toWake = peersMutex.withLock {
                    peers.values.mapNotNull { peer ->
                        if (pairedStore.isPaired(peer.deviceId) &&
                            !peer.keyMismatchBlocked &&
                            peer.state != ConnectionState.CONNECTED_AUTHENTICATED
                        ) {
                            peer.reconnectWake.trySend(Unit)
                            peer.deviceId
                        } else {
                            null
                        }
                    }
                }
                for (id in toWake) {
                    spawnReconnectLoop(id)
                }
            }
        }
    }

    suspend fun resolveAddress(raw: String): HostPort =
        resolveConnectTarget(raw, ProtocolConstants.DEFAULT_TCP_PORT, currentTailscaleSnapshot.magicDnsSuffix)

    suspend fun connectByAddressString(raw: String): String =
        connectByAddress(resolveAddress(raw))

    suspend fun requestPairByAddressString(raw: String): Pair<String, String> =
        requestPairByAddress(resolveAddress(raw))

    suspend fun setDeviceName(name: String) {
        val trimmed = name.trim()
        require(trimmed.isNotEmpty()) { "device name cannot be empty" }
        currentDeviceName = trimmed
        refreshSnapshot()
    }

    suspend fun setCapabilities(capabilities: List<String>) {
        val normalized = normalizeCapabilities(capabilities)
        currentCapabilities = normalized
        if (!started.get()) return
        udpEngine?.triggerProbe()
        mdnsProvider.updateAdvertisement(currentDeviceName, normalized, currentFormFactor)
        val targets = peersMutex.withLock {
            peers.values
                .filter { it.state == ConnectionState.CONNECTED_AUTHENTICATED }
                .mapNotNull {
                    it.activeConn
                        ?.takeIf { c -> !c.closed.get() && c.supportsCapabilitiesUpdate }
                        ?.outboundChannel
                }
        }
        if (targets.isNotEmpty()) {
            val msg = ControlMessage.CapabilitiesUpdated(
                CapabilitiesUpdatedPayload(
                    capabilities = normalized,
                    formFactor = currentFormFactor,
                ),
            )
            for (ch in targets) {
                ch.trySend(msg)
            }
        }
        refreshSnapshot()
    }

    suspend fun listPeers(): List<PeerSnapshot> {
        val pairedMap = pairedStore.list().associateBy { it.deviceId }
        return peersMutex.withLock {
            peers.values.map { p ->
                val rec = pairedMap[p.deviceId]
                val active = p.activeConn?.takeIf { !it.closed.get() }
                PeerSnapshot(
                    deviceId = p.deviceId,
                    deviceName = p.deviceName,
                    deviceType = p.deviceType,
                    capabilities = p.capabilities ?: rec?.capabilities,
                    formFactor = p.formFactor ?: rec?.formFactor?.normalizedOrNull(),
                    paired = rec != null,
                    state = p.state,
                    knownAddresses = rec?.knownAddresses ?: emptyList(),
                    discoveredAddrs = p.discoveredAddrs.toList(),
                    certFingerprint = p.certFingerprint,
                    battery = p.battery,
                    pendingPairing = p.pendingPairing,
                    tailscaleAddress = p.tailscaleAddress ?: rec?.tailscaleAddress,
                    activeAddress = active?.remoteListenAddr,
                    activeTransport = active?.transport,
                )
            }.sortedWith(compareBy<PeerSnapshot> { it.deviceName }.thenBy { it.deviceId })
        }
    }

    suspend fun listTransfers(): List<TransferSnapshot> = transfers.listSnapshots()

    /** Recent text messages (oldest first), optionally filtered by peer device id. */
    suspend fun listMessages(deviceId: String? = null): List<MessageRecord> =
        messagesMutex.withLock { currentMessageStore.list(deviceId) }

    private suspend fun messagesSnapshot(): List<MessageRecord> =
        messagesMutex.withLock { currentMessageStore.list(null) }

    private suspend fun recordMessage(rec: MessageRecord) {
        messagesMutex.withLock { currentMessageStore.append(rec) }
    }

    suspend fun setMessageStore(store: MessageStore) {
        messagesMutex.withLock { currentMessageStore = store }
        refreshSnapshot()
    }

    suspend fun clearMessages() {
        messagesMutex.withLock { currentMessageStore.clear() }
        refreshSnapshot()
    }

    suspend fun listPendingPairRequests(): List<PendingPairInfo> = peersMutex.withLock {
        peers.values.mapNotNull { it.pendingPairing }.filter { it.incoming }
    }

    fun triggerDiscovery() {
        tailscaleRefreshChannel.trySend(Unit)
        udpEngine?.triggerProbe()
        if (mdnsProvider !is NoopMdnsProvider) {
            scope.launch {
                markMdnsPeersPendingRefresh()
                mdnsProvider.refresh()
            }
        } else {
            mdnsProvider.refresh()
        }
    }

    suspend fun onNetworkChanged() {
        triggerDiscovery()
        val probeWindow = min(2500L, maxOf(400L, config.heartbeatIntervalMs * 2))
        val now = System.currentTimeMillis()
        val toWake = mutableListOf<String>()

        peersMutex.withLock {
            for (peer in peers.values) {
                val conn = peer.activeConn
                if (conn != null && !conn.closed.get()) {
                    conn.probeDeadlineMs.compareAndSet(0L, now + probeWindow)
                    conn.probeTrigger.trySend(Unit)
                } else if (pairedStore.isPaired(peer.deviceId) && !peer.keyMismatchBlocked) {
                    peer.reconnectWake.trySend(Unit)
                    toWake.add(peer.deviceId)
                }
            }
        }
        toWake.forEach { spawnReconnectLoop(it) }
    }

    suspend fun connectByAddress(addr: HostPort): String = connectOutboundAndHello(addr)

    suspend fun connectPeer(deviceId: String) {
        val rec = pairedStore.get(deviceId)
        val known = rec?.knownAddresses ?: emptyList()
        val storedTs = rec?.tailscaleAddress
        val (discovered, runtimeTs) = peersMutex.withLock {
            val p = peers[deviceId]
            (p?.discoveredAddrs?.toList() ?: emptyList()) to p?.tailscaleAddress
        }
        val candidates = sortCandidateAddresses(
            discovered = discovered,
            known = known,
            tailscaleAddr = runtimeTs ?: storedTs,
            allowTailscale = enableTailscale,
        )
        if (candidates.isEmpty()) {
            throw IOException("no known or discovered addresses for $deviceId")
        }
        var lastErr: Throwable? = null
        for (addr in candidates) {
            try {
                connectOutboundAndHello(addr)
                return
            } catch (t: Throwable) {
                lastErr = t
            }
        }
        throw lastErr ?: IOException("failed to connect to $deviceId")
    }

    suspend fun requestPair(deviceId: String): String {
        if (pairedStore.isPaired(deviceId)) {
            throw IllegalStateException("device $deviceId is already paired")
        }
        val hasConn = peersMutex.withLock {
            val c = peers[deviceId]?.activeConn
            c != null && !c.closed.get()
        }
        if (!hasConn) {
            connectPeer(deviceId)
        }

        val (outbound, sas, remoteName, remoteType, remoteForm, remoteFp) = peersMutex.withLock {
            val p = peers[deviceId] ?: throw IOException("device not found: $deviceId")
            val c = p.activeConn?.takeIf { !it.closed.get() } ?: throw IOException("device not connected: $deviceId")
            val code = computeSas(identity.certFingerprint, c.tlsPeerFp)
            p.pendingPairing = PendingPairInfo(
                deviceId = deviceId,
                deviceName = p.deviceName,
                deviceType = p.deviceType,
                verificationCode = code,
                certFingerprint = c.tlsPeerFp,
                incoming = false,
                formFactor = p.formFactor,
            )
            Tuple6(c.outboundChannel, code, p.deviceName, p.deviceType, p.formFactor, c.tlsPeerFp)
        }

        outbound.send(
            ControlMessage.PairRequest(
                PairRequestPayload(
                    deviceId = identity.deviceId,
                    deviceName = currentDeviceName,
                    deviceType = config.deviceType,
                    certFingerprint = identity.certFingerprint,
                    verificationCode = sas,
                ),
            ),
        )
        refreshSnapshot()
        return sas
    }

    suspend fun requestPairByAddress(addr: HostPort): Pair<String, String> {
        val id = connectOutboundAndHello(addr)
        val sas = requestPair(id)
        return id to sas
    }

    suspend fun approvePair(deviceId: String) {
        respondPair(deviceId, accepted = true, reason = null)
    }

    suspend fun rejectPair(deviceId: String, reason: String? = null) {
        respondPair(deviceId, accepted = false, reason = reason)
    }

    private suspend fun respondPair(deviceId: String, accepted: Boolean, reason: String?) {
        val info = peersMutex.withLock {
            val p = peers[deviceId] ?: throw IOException("device not found: $deviceId")
            val pending = p.pendingPairing ?: throw IllegalStateException("no pending pair request for $deviceId")
            p.pendingPairing = null
            val c = p.activeConn?.takeIf { !it.closed.get() } ?: throw IOException("device not connected: $deviceId")
            if (accepted) {
                p.state = ConnectionState.CONNECTED_AUTHENTICATED
            }
            PendingAcceptSnapshot(
                outbound = c.outboundChannel,
                listenAddr = c.remoteListenAddr,
                remoteFp = pending.certFingerprint,
                devName = p.deviceName,
                devType = p.deviceType,
                tsAddr = p.tailscaleAddress,
                capabilities = p.capabilities,
                formFactor = p.formFactor,
            )
        }

        if (accepted) {
            val now = System.currentTimeMillis()
            pairedStore.upsert(
                PairedDeviceRecord(
                    deviceId = deviceId,
                    deviceName = info.devName,
                    deviceType = info.devType,
                    certFingerprint = info.remoteFp,
                    knownAddresses = listOf(info.listenAddr),
                    pairedAtMs = now,
                    lastSeenMs = now,
                    tailscaleAddress = info.tsAddr ?: info.listenAddr.takeIf { isTailscaleHost(it.host) },
                    capabilities = info.capabilities,
                    formFactor = info.formFactor,
                ),
            )
        }

        info.outbound.send(ControlMessage.PairResponse(PairResponsePayload(accepted = accepted, reason = reason)))

        if (accepted) {
            emit(ArmadaEvent.Paired(deviceId, info.devName, info.devType, info.remoteFp))
            emit(ArmadaEvent.PeerStateChanged(deviceId, ConnectionState.CONNECTED_AUTHENTICATED))
            val bat = batteryProvider.current()
            info.outbound.trySend(
                ControlMessage.BatteryStatus(
                    BatteryStatusPayload(bat.level, bat.isCharging, bat.isPresent),
                ),
            )
        } else {
            emit(ArmadaEvent.PairingRejected(deviceId, reason))
        }
        refreshSnapshot()
    }

    suspend fun unpairDevice(deviceId: String) {
        val removed = pairedStore.remove(deviceId)
        val now = System.currentTimeMillis()
        var removedFromPeers = false
        val conn = peersMutex.withLock {
            val p = peers[deviceId] ?: return@withLock null
            p.battery = null
            p.pendingPairing = null
            p.keyMismatchBlocked = false
            p.state = ConnectionState.DISCONNECTED
            val c = p.activeConn
            p.activeConn = null
            if (!p.isDiscoveryFresh(now, config.discoveryStaleTimeoutMs, config.mdnsLostGraceMs)) {
                p.reconnectWake.close()
                peers.remove(deviceId)
                removedFromPeers = true
            }
            c
        }
        if (conn != null && !conn.closed.get()) {
            runCatching {
                conn.outboundChannel.trySend(ControlMessage.Unpair(UnpairPayload(reason = "user_removed")))
                delay(40)
            }
            conn.closeNow()
        }
        if (removed != null) {
            emit(ArmadaEvent.Unpaired(deviceId, "user_removed"))
            emit(ArmadaEvent.PeerStateChanged(deviceId, ConnectionState.DISCONNECTED))
        } else if (removedFromPeers) {
            emit(ArmadaEvent.PeerStateChanged(deviceId, ConnectionState.DISCONNECTED))
        }
        refreshSnapshot()
    }

    suspend fun updateLocalBattery(state: BatteryState) {
        if (batteryProvider is StaticBatteryProvider) {
            batteryProvider.set(state)
        } else {
            broadcastBatteryState(state)
        }
    }

    private suspend fun broadcastBatteryState(state: BatteryState) {
        val msg = ControlMessage.BatteryStatus(
            BatteryStatusPayload(state.level, state.isCharging, state.isPresent),
        )
        val chans = peersMutex.withLock {
            peers.values
                .filter { it.state == ConnectionState.CONNECTED_AUTHENTICATED }
                .mapNotNull { it.activeConn?.takeIf { c -> !c.closed.get() }?.outboundChannel }
        }
        for (ch in chans) {
            ch.trySend(msg)
        }
    }

    suspend fun sendFiles(deviceId: String, sources: List<FileInputSource>): TransferSnapshot {
        if (sources.isEmpty()) throw IllegalArgumentException("no files provided")
        if (!pairedStore.isPaired(deviceId)) throw IllegalStateException("device $deviceId is not paired")

        val outbound = peersMutex.withLock {
            val p = peers[deviceId] ?: throw IOException("device not found: $deviceId")
            if (p.state != ConnectionState.CONNECTED_AUTHENTICATED) {
                throw IOException("device $deviceId is not authenticated")
            }
            p.activeConn?.takeIf { !it.closed.get() }?.outboundChannel
                ?: throw IOException("device $deviceId is not connected")
        }

        val items = sources.mapIndexed { idx, src ->
            FileOfferItem(
                fileId = "f-$idx-${UUID.randomUUID().toString().replace("-", "")}",
                name = sanitizeFilename(src.name),
                size = src.size,
                mimeType = src.mimeType,
            )
        }
        val transferId = UUID.randomUUID().toString()
        val snap = transfers.registerOutgoing(transferId, deviceId, items.zip(sources))

        outbound.send(ControlMessage.FileOffer(FileOfferPayload(transferId, items)))
        emit(ArmadaEvent.TransferOffered(snap))
        refreshSnapshot()
        return snap
    }

    suspend fun sendMessage(deviceId: String, text: String): MessageRecord {
        require(isValidMessageText(text)) {
            "message text must be 1..=${ProtocolConstants.MAX_TEXT_MESSAGE_BYTES} UTF-8 bytes"
        }
        if (!pairedStore.isPaired(deviceId)) throw IllegalStateException("device $deviceId is not paired")

        val outbound = peersMutex.withLock {
            val p = peers[deviceId] ?: throw IOException("device not found: $deviceId")
            if (p.state != ConnectionState.CONNECTED_AUTHENTICATED) {
                throw IOException("device $deviceId is not authenticated")
            }
            p.activeConn?.takeIf { !it.closed.get() }?.outboundChannel
                ?: throw IOException("device $deviceId is not connected")
        }

        val id = UUID.randomUUID().toString()
        outbound.send(ControlMessage.TextMessage(TextMessagePayload(id, text)))
        val rec = MessageRecord(id, deviceId, MessageDirection.OUTGOING, text, System.currentTimeMillis())
        recordMessage(rec)
        emit(ArmadaEvent.MessageSent(rec))
        refreshSnapshot()
        return rec
    }

    suspend fun shareUrl(deviceId: String, url: String, title: String? = null): SharedUrlRecord {
        val normalizedUrl = validateAndNormalizeShareUrl(url)
            ?: throw IllegalArgumentException(
                "invalid share URL: only http:// and https:// URLs up to ${ProtocolConstants.MAX_SHARE_URL_BYTES} bytes are allowed",
            )
        val normalizedTitle = normalizeShareTitle(title)
        if (!pairedStore.isPaired(deviceId)) throw IllegalStateException("device $deviceId is not paired")

        val outbound = peersMutex.withLock {
            val p = peers[deviceId] ?: throw IOException("device not found: $deviceId")
            if (p.state != ConnectionState.CONNECTED_AUTHENTICATED) {
                throw IOException("device $deviceId is not authenticated")
            }
            p.activeConn?.takeIf { !it.closed.get() }?.outboundChannel
                ?: throw IOException("device $deviceId is not connected")
        }

        val id = UUID.randomUUID().toString()
        outbound.send(ControlMessage.ShareUrl(ShareUrlPayload(id, normalizedUrl, normalizedTitle)))
        val rec = SharedUrlRecord(
            shareId = id,
            deviceId = deviceId,
            url = normalizedUrl,
            title = normalizedTitle,
            timestampMs = System.currentTimeMillis(),
        )
        emit(ArmadaEvent.UrlSent(rec))
        return rec
    }

    private suspend fun sendAuthenticatedControl(deviceId: String, msg: ControlMessage) {
        if (!pairedStore.isPaired(deviceId)) throw IllegalStateException("device $deviceId is not paired")
        val outbound = peersMutex.withLock {
            val p = peers[deviceId] ?: throw IOException("device not found: $deviceId")
            if (p.state != ConnectionState.CONNECTED_AUTHENTICATED) {
                throw IOException("device $deviceId is not authenticated")
            }
            p.activeConn?.takeIf { !it.closed.get() }?.outboundChannel
                ?: throw IOException("device $deviceId is not connected")
        }
        outbound.send(msg)
    }

    suspend fun authenticatedPeerIds(): List<String> = peersMutex.withLock {
        peers.values
            .filter { pairedStore.isPaired(it.deviceId) && it.state == ConnectionState.CONNECTED_AUTHENTICATED }
            .map { it.deviceId }
    }

    suspend fun sendSmsNotification(deviceId: String, payload: SmsNotificationPayload) {
        sendAuthenticatedControl(deviceId, ControlMessage.SmsNotification(payload))
    }

    suspend fun broadcastSmsNotification(payload: SmsNotificationPayload) {
        for (peerId in authenticatedPeerIds()) {
            runCatching { sendSmsNotification(peerId, payload) }
        }
    }

    suspend fun sendSmsNotificationDismissed(deviceId: String, payload: SmsNotificationDismissedPayload) {
        sendAuthenticatedControl(deviceId, ControlMessage.SmsNotificationDismissed(payload))
    }

    suspend fun broadcastSmsNotificationDismissed(payload: SmsNotificationDismissedPayload) {
        for (peerId in authenticatedPeerIds()) {
            runCatching { sendSmsNotificationDismissed(peerId, payload) }
        }
    }

    suspend fun sendSmsReply(deviceId: String, payload: SmsReplyPayload) {
        require(isValidSmsReplyText(payload.body)) {
            "SMS reply text must be 1..=${ProtocolConstants.MAX_TEXT_MESSAGE_BYTES} UTF-8 bytes and non-blank"
        }
        sendAuthenticatedControl(deviceId, ControlMessage.SmsReply(payload))
    }

    suspend fun sendSmsReplyResult(deviceId: String, payload: SmsReplyResultPayload) {
        sendAuthenticatedControl(deviceId, ControlMessage.SmsReplyResult(payload))
    }

    suspend fun requestSmsConversations(deviceId: String, limit: Int = 50): String {
        val requestId = UUID.randomUUID().toString()
        sendAuthenticatedControl(
            deviceId,
            ControlMessage.SmsConversationsRequest(SmsConversationsRequestPayload(requestId, limit)),
        )
        return requestId
    }

    suspend fun sendSmsConversationsResponse(deviceId: String, payload: SmsConversationsResponsePayload) {
        sendAuthenticatedControl(deviceId, ControlMessage.SmsConversationsResponse(payload))
    }

    suspend fun requestSmsMessages(
        deviceId: String,
        threadKey: String,
        limit: Int = 50,
        beforeTsMs: Long? = null,
    ): String {
        val requestId = UUID.randomUUID().toString()
        sendAuthenticatedControl(
            deviceId,
            ControlMessage.SmsMessagesRequest(SmsMessagesRequestPayload(requestId, threadKey, limit, beforeTsMs)),
        )
        return requestId
    }

    suspend fun sendSmsMessagesResponse(deviceId: String, payload: SmsMessagesResponsePayload) {
        sendAuthenticatedControl(deviceId, ControlMessage.SmsMessagesResponse(payload))
    }

    suspend fun cancelTransfer(transferId: String) {
        cancelTransferInternal(transferId, "cancelled_by_user")
    }

    private suspend fun cancelTransferInternal(transferId: String, reason: String) {
        val (peerId, snap) = transfers.cancelTransfer(transferId, reason)
            ?: throw IOException("transfer not active or unknown: $transferId")
        val ch = peersMutex.withLock { peers[peerId]?.activeConn?.takeIf { !it.closed.get() }?.outboundChannel }
        ch?.trySend(ControlMessage.FileCancel(FileCancelPayload(transferId, reason)))
        emit(ArmadaEvent.TransferCancelled(snap))
        refreshSnapshot()
    }

    suspend fun shutdown() {
        if (!stopped.compareAndSet(false, true)) return
        udpEngine?.stop()
        tailscaleRefreshChannel.close()
        runCatching { tailscaleProvider.stop() }
        runCatching { mdnsProvider.stop() }
        batteryProvider.stop()
        runCatching { serverSocket?.close() }
        peersMutex.withLock {
            for (p in peers.values) {
                p.activeConn?.closeNow()
                p.reconnectWake.close()
            }
        }
        scope.cancel()
    }

    private fun emit(event: ArmadaEvent) {
        _events.tryEmit(event)
    }

    private suspend fun refreshSnapshot() {
        if (!started.get() || stopped.get()) return
        _snapshot.value = ArmadaSnapshot(
            localInfo = localInfo(),
            peers = listPeers(),
            transfers = listTransfers(),
            pendingPairRequests = listPendingPairRequests(),
            messages = messagesSnapshot(),
        )
    }

    private suspend fun supersedeEndpointLocked(
        ownerId: String,
        addr: HostPort,
    ): List<Pair<String, DiscoverySource>> {
        val evicted = mutableListOf<Pair<String, DiscoverySource>>()
        val iter = peers.entries.iterator()
        while (iter.hasNext()) {
            val (otherId, other) = iter.next()
            if (otherId == ownerId) continue
            val removed = other.discoveredAddrs.removeAll { it == addr }
            if (!removed) continue
            val connAlive = other.activeConn?.let { !it.closed.get() } == true
            if (!pairedStore.isPaired(otherId) &&
                !connAlive &&
                other.pendingPairing == null &&
                other.discoveredAddrs.isEmpty()
            ) {
                evicted.add(otherId to other.primaryDiscoverySource())
                other.reconnectWake.close()
                iter.remove()
            }
        }
        return evicted
    }

    private suspend fun sweepStaleUnpairedPeers() {
        val now = System.currentTimeMillis()
        val staleTimeoutMs = config.discoveryStaleTimeoutMs
        val graceMs = min(config.mdnsLostGraceMs, staleTimeoutMs)
        val evicted = mutableListOf<Pair<String, DiscoverySource>>()
        peersMutex.withLock {
            val iter = peers.entries.iterator()
            while (iter.hasNext()) {
                val (id, p) = iter.next()
                val connAlive = p.activeConn?.let { !it.closed.get() } == true
                if (!pairedStore.isPaired(id) &&
                    !connAlive &&
                    p.pendingPairing == null &&
                    !p.isDiscoveryFresh(now, staleTimeoutMs, graceMs)
                ) {
                    evicted.add(id to p.primaryDiscoverySource())
                    p.reconnectWake.close()
                    iter.remove()
                }
            }
        }
        if (evicted.isNotEmpty()) {
            for ((id, src) in evicted) {
                emit(ArmadaEvent.DiscoveryLost(id, src))
            }
            refreshSnapshot()
        }
    }

    private suspend fun markMdnsPeersPendingRefresh() {
        val now = System.currentTimeMillis()
        peersMutex.withLock {
            for (p in peers.values) {
                if (p.mdnsActive) {
                    p.recordMdnsLost(now)
                }
            }
        }
    }

    private suspend fun handleDiscoveryEvent(evt: DiscoveryEvent) {
        when (evt) {
            is DiscoveryEvent.Found -> {
                val dev = evt.device
                if (dev.deviceId == identity.deviceId) return
                val isTsDiscovery = dev.source == DiscoverySource.TAILSCALE || isTailscaleHost(dev.addr.host)
                if (isTsDiscovery && !enableTailscale) return
                val isPaired = pairedStore.isPaired(dev.deviceId)
                val hasActiveXfer = if (isPaired && !isTsDiscovery) {
                    transfers.hasActiveForPeer(dev.deviceId)
                } else {
                    false
                }
                val now = System.currentTimeMillis()
                var lanUpgradeAddr: HostPort? = null
                val outcome = peersMutex.withLock {
                    val conflictConn = peers.entries
                        .firstOrNull { (otherId, other) ->
                            otherId != dev.deviceId &&
                                other.activeConn?.let { !it.closed.get() && it.remoteListenAddr == dev.addr } == true
                        }
                        ?.value
                        ?.activeConn
                    if (conflictConn != null) {
                        val probeWindow = min(2500L, maxOf(400L, config.heartbeatIntervalMs * 2))
                        conflictConn.probeDeadlineMs.compareAndSet(0L, now + probeWindow)
                        conflictConn.probeTrigger.trySend(Unit)
                        if (!isPaired) {
                            return@withLock null
                        }
                    }

                    val entry = peers.getOrPut(dev.deviceId) {
                        PeerRuntime(dev.deviceId, dev.deviceName, dev.deviceType)
                    }
                    entry.deviceName = dev.deviceName
                    entry.deviceType = dev.deviceType
                    if (entry.state != ConnectionState.CONNECTED_AUTHENTICATED) {
                        if (dev.capabilities != null) {
                            entry.capabilities = normalizeCapabilities(dev.capabilities)
                        }
                        val normForm = dev.formFactor?.normalizedOrNull()
                        if (normForm != null) {
                            entry.formFactor = normForm
                        }
                    }
                    entry.pushDiscoveredAddr(dev.addr)
                    entry.recordDiscovery(dev.source, now)
                    val evicted = supersedeEndpointLocked(dev.deviceId, dev.addr)
                    val blocked = entry.keyMismatchBlocked
                    var wakeReconnect = false
                    if (isPaired && !blocked) {
                        if (entry.state != ConnectionState.CONNECTED_AUTHENTICATED) {
                            wakeReconnect = true
                            entry.reconnectWake.trySend(Unit)
                        } else if (!isTsDiscovery &&
                            !hasActiveXfer &&
                            entry.activeConn?.let { !it.closed.get() && it.transport == ConnectionTransport.TAILSCALE } == true &&
                            (now - entry.lastLanUpgradeMs) >= config.lanUpgradeCooldownMs
                        ) {
                            entry.lastLanUpgradeMs = now
                            lanUpgradeAddr = dev.addr
                        }
                    }
                    Triple(wakeReconnect, blocked, evicted)
                } ?: return

                val (wakeReconnect, blocked, evicted) = outcome
                if (isPaired) {
                    pairedStore.recordAddress(dev.deviceId, dev.addr)
                }
                emit(
                    ArmadaEvent.DiscoveryFound(
                        dev.deviceId,
                        dev.deviceName,
                        dev.deviceType,
                        dev.addr,
                        dev.source,
                        dev.capabilities,
                        dev.formFactor,
                    ),
                )
                for ((evId, evSrc) in evicted) {
                    emit(ArmadaEvent.DiscoveryLost(evId, evSrc))
                }
                refreshSnapshot()
                if (wakeReconnect && !blocked) {
                    spawnReconnectLoop(dev.deviceId)
                }
                val upgradeTarget = lanUpgradeAddr
                if (upgradeTarget != null) {
                    scope.launch(Dispatchers.IO) {
                        runCatching { connectOutboundAndHello(upgradeTarget) }
                    }
                }
            }
            is DiscoveryEvent.Lost -> {
                val now = System.currentTimeMillis()
                var removedFromPeers = false
                if (evt.source == DiscoverySource.MDNS) {
                    val isPaired = pairedStore.isPaired(evt.deviceId)
                    peersMutex.withLock {
                        val entry = peers[evt.deviceId]
                        if (entry != null) {
                            entry.recordMdnsLost(now)
                            val connAlive = entry.activeConn?.let { !it.closed.get() } == true
                            if (!isPaired &&
                                !connAlive &&
                                entry.pendingPairing == null &&
                                !entry.isDiscoveryFresh(now, config.discoveryStaleTimeoutMs, config.mdnsLostGraceMs)
                            ) {
                                entry.reconnectWake.close()
                                peers.remove(evt.deviceId)
                                removedFromPeers = true
                            }
                        }
                    }
                }
                emit(ArmadaEvent.DiscoveryLost(evt.deviceId, evt.source))
                if (removedFromPeers) {
                    refreshSnapshot()
                }
            }
        }
    }

    private suspend fun handleInboundSocket(socket: SSLSocket) {
        try {
            runCatching {
                socket.tcpNoDelay = true
                socket.keepAlive = true
            }
            socket.soTimeout = 5000
            socket.startHandshake()
            val tlsPeerFp = ArmadaTlsContext.peerFingerprint(socket)
            val inp = DataInputStream(BufferedInputStream(socket.inputStream))
            val out = DataOutputStream(BufferedOutputStream(socket.outputStream))
            val streamType = inp.readByte()
            socket.soTimeout = 0

            val remoteHost = socket.inetAddress?.hostAddress?.substringBefore('%') ?: "127.0.0.1"
            val remoteSocketAddr = HostPort(remoteHost, socket.port)

            when (streamType) {
                ProtocolConstants.STREAM_CONTROL -> {
                    runControlConnection(
                        socket = socket,
                        inp = inp,
                        out = out,
                        peerSocketAddr = remoteSocketAddr,
                        tlsPeerFp = tlsPeerFp,
                        isOutbound = false,
                        ready = null,
                    )
                }
                ProtocolConstants.STREAM_DATA -> {
                    handleInboundDataStream(socket, inp, out, tlsPeerFp)
                }
                else -> {
                    runCatching { socket.close() }
                }
            }
        } catch (_: Throwable) {
            runCatching { socket.close() }
        }
    }

    private suspend fun connectOutboundAndHello(addr: HostPort): String {
        val (socket, tlsPeerFp, inp, out) = withContext(Dispatchers.IO) {
            val s = tlsCtx.connect(InetSocketAddress(addr.host, addr.port), timeoutMs = 3000)
            val fp = ArmadaTlsContext.peerFingerprint(s)
            val o = DataOutputStream(BufferedOutputStream(s.outputStream))
            val i = DataInputStream(BufferedInputStream(s.inputStream))
            o.writeByte(ProtocolConstants.STREAM_CONTROL.toInt())
            o.flush()
            Tuple4(s, fp, i, o)
        }

        val ready = CompletableDeferred<String>()
        scope.launch(Dispatchers.IO) {
            runControlConnection(
                socket = socket,
                inp = inp,
                out = out,
                peerSocketAddr = addr,
                tlsPeerFp = tlsPeerFp,
                isOutbound = true,
                ready = ready,
            )
        }
        return withTimeout(5000L) { ready.await() }
    }

    private suspend fun runControlConnection(
        socket: SSLSocket,
        inp: DataInputStream,
        out: DataOutputStream,
        peerSocketAddr: HostPort,
        tlsPeerFp: String,
        isOutbound: Boolean,
        ready: CompletableDeferred<String>?,
    ) {
        var connId = 0L
        var peerId: String? = null
        var connHandle: ActiveConnHandle? = null

        try {
            val localTsIp = if (enableTailscale) currentTailscaleSnapshot.selfIp else null
            val hello = ControlMessage.Hello(
                HelloPayload(
                    deviceId = identity.deviceId,
                    deviceName = currentDeviceName,
                    deviceType = config.deviceType,
                    protocolVersion = ProtocolConstants.PROTOCOL_VERSION,
                    tcpPort = actualTcpPort,
                    certFingerprint = identity.certFingerprint,
                    tailscaleIp = localTsIp,
                    capabilities = currentCapabilities,
                    formFactor = currentFormFactor,
                ),
            )
            FrameCodec.writeControlMessage(out, hello)

            socket.soTimeout = 5000
            val firstMsg = FrameCodec.readControlMessage(inp)
            socket.soTimeout = 0

            val remoteHello = (firstMsg as? ControlMessage.Hello)?.payload
                ?: throw IOException("expected hello as first frame, got ${firstMsg.msgType}")

            if (remoteHello.protocolVersion != ProtocolConstants.PROTOCOL_VERSION) {
                val err = IOException("protocol version mismatch: ${remoteHello.protocolVersion}")
                runCatching {
                    FrameCodec.writeControlMessage(
                        out,
                        ControlMessage.Error(ErrorPayload("PROTOCOL_ERROR", err.message ?: "version mismatch")),
                    )
                }
                throw err
            }
            if (remoteHello.deviceId == identity.deviceId) {
                throw IOException("cannot connect to self")
            }
            if (!remoteHello.certFingerprint.equals(tlsPeerFp, ignoreCase = true)) {
                val msg = "hello cert_fingerprint does not match TLS leaf certificate"
                runCatching {
                    FrameCodec.writeControlMessage(out, ControlMessage.Error(ErrorPayload("KEY_MISMATCH", msg)))
                }
                emit(ArmadaEvent.SecurityError(remoteHello.deviceId, peerSocketAddr, "KEY_MISMATCH", msg))
                throw SecurityException(msg)
            }

            val rId = remoteHello.deviceId
            peerId = rId
            val remoteCaps = remoteHello.capabilities?.let { normalizeCapabilities(it) }
            val remoteForm = remoteHello.formFactor?.normalizedOrNull()
            val supportsCapsUpdate = remoteCaps != null
            val remoteListenAddr = HostPort(peerSocketAddr.host, remoteHello.tcpPort)
            val connTransport = ConnectionTransport.fromHost(peerSocketAddr.host)
            val helloTsAddr = remoteHello.tailscaleIp
                ?.trim()
                ?.let { rawTs -> parseNumericIp(rawTs)?.takeIf { isTailscaleIp(it) }?.hostAddress }
                ?.let { cleanIp -> HostPort(cleanIp, remoteHello.tcpPort) }
            val inferredTsAddr = if (isTailscaleHost(remoteListenAddr.host)) {
                remoteListenAddr
            } else {
                helloTsAddr
            }

            val pairedRec = pairedStore.get(rId)
            val isPaired = if (pairedRec != null) {
                if (!pairedRec.certFingerprint.equals(tlsPeerFp, ignoreCase = true)) {
                    val msg = "certificate fingerprint mismatch for paired device $rId: expected ${pairedRec.certFingerprint}, got $tlsPeerFp"
                    runCatching {
                        FrameCodec.writeControlMessage(out, ControlMessage.Error(ErrorPayload("KEY_MISMATCH", msg)))
                    }
                    peersMutex.withLock {
                        val entry = peers.getOrPut(rId) {
                            PeerRuntime(rId, remoteHello.deviceName, remoteHello.deviceType)
                        }
                        entry.keyMismatchBlocked = true
                        entry.state = ConnectionState.DISCONNECTED
                    }
                    emit(ArmadaEvent.SecurityError(rId, peerSocketAddr, "KEY_MISMATCH", msg))
                    emit(ArmadaEvent.PeerStateChanged(rId, ConnectionState.DISCONNECTED))
                    refreshSnapshot()
                    throw SecurityException(msg)
                }
                true
            } else {
                false
            }

            connId = nextConnId.getAndIncrement()
            val outboundChan = Channel<ControlMessage>(capacity = 128)
            val closed = AtomicBoolean(false)
            val lastActivityMs = AtomicLong(System.currentTimeMillis())
            val probeDeadlineMs = AtomicLong(0L)
            val probeTrigger = Channel<Unit>(Channel.CONFLATED)

            val handle = ActiveConnHandle(
                connId = connId,
                isOutbound = isOutbound,
                remoteListenAddr = remoteListenAddr,
                transport = connTransport,
                tlsPeerFp = tlsPeerFp,
                supportsCapabilitiesUpdate = supportsCapsUpdate,
                socket = socket,
                outboundChannel = outboundChan,
                closed = closed,
                probeDeadlineMs = probeDeadlineMs,
                probeTrigger = probeTrigger,
            )

            var keepThisConn = true
            val newState = if (isPaired) ConnectionState.CONNECTED_AUTHENTICATED else ConnectionState.CONNECTED_UNPAIRED

            val evicted = peersMutex.withLock {
                val entry = peers.getOrPut(rId) {
                    PeerRuntime(rId, remoteHello.deviceName, remoteHello.deviceType)
                }
                entry.deviceName = remoteHello.deviceName
                entry.deviceType = remoteHello.deviceType
                if (remoteCaps != null) {
                    entry.capabilities = remoteCaps
                }
                if (remoteForm != null) {
                    entry.formFactor = remoteForm
                }
                entry.certFingerprint = tlsPeerFp
                entry.keyMismatchBlocked = false
                entry.pushDiscoveredAddr(remoteListenAddr)
                if (inferredTsAddr != null) {
                    entry.tailscaleAddress = inferredTsAddr
                    if (inferredTsAddr != remoteListenAddr) {
                        entry.pushDiscoveredAddr(inferredTsAddr)
                    }
                }
                val superseded = supersedeEndpointLocked(rId, remoteListenAddr)

                val existing = entry.activeConn
                if (existing != null && !existing.closed.get()) {
                    when {
                        existing.transport == ConnectionTransport.TAILSCALE &&
                            connTransport == ConnectionTransport.LAN -> {
                            // LAN always supersedes an active Tailscale connection.
                            existing.closeNow()
                        }
                        existing.transport == ConnectionTransport.LAN &&
                            connTransport == ConnectionTransport.TAILSCALE -> {
                            if (existing.probeDeadlineMs.get() > 0L) {
                                existing.closeNow()
                            } else {
                                keepThisConn = false
                                val probeWindow = min(2500L, maxOf(400L, config.heartbeatIntervalMs * 2))
                                existing.probeDeadlineMs.compareAndSet(0L, System.currentTimeMillis() + probeWindow)
                                existing.probeTrigger.trySend(Unit)
                            }
                        }
                        existing.isOutbound != isOutbound -> {
                            val preferOutbound = identity.deviceId < rId
                            if (isOutbound != preferOutbound) {
                                keepThisConn = false
                            } else {
                                existing.closeNow()
                            }
                        }
                        else -> {
                            existing.closeNow()
                        }
                    }
                }

                if (keepThisConn) {
                    entry.state = newState
                    entry.activeConn = handle
                }
                superseded
            }

            for ((evId, evSrc) in evicted) {
                emit(ArmadaEvent.DiscoveryLost(evId, evSrc))
            }

            if (isPaired && inferredTsAddr != null && (inferredTsAddr != remoteListenAddr || !keepThisConn)) {
                pairedStore.recordTailscaleAddress(rId, inferredTsAddr)
            }

            if (!keepThisConn) {
                if (evicted.isNotEmpty()) {
                    refreshSnapshot()
                }
                ready?.complete(rId)
                handle.closeNow()
                return
            }

            connHandle = handle
            if (isPaired) {
                pairedStore.recordAddress(rId, remoteListenAddr)
                pairedStore.recordMetadata(
                    deviceId = rId,
                    deviceName = remoteHello.deviceName,
                    capabilities = remoteCaps,
                    formFactor = remoteForm,
                )
            }
            emit(ArmadaEvent.PeerStateChanged(rId, newState))
            refreshSnapshot()

            if (isPaired) {
                val bat = batteryProvider.current()
                outboundChan.trySend(
                    ControlMessage.BatteryStatus(BatteryStatusPayload(bat.level, bat.isCharging, bat.isPresent)),
                )
            }

            ready?.complete(rId)

            val writeMutex = Mutex()
            val seqCounter = AtomicLong(1L)

            // Outbound writer coroutine
            val writerJob = scope.launch(Dispatchers.IO) {
                try {
                    for (msg in outboundChan) {
                        if (closed.get()) break
                        writeMutex.withLock {
                            FrameCodec.writeControlMessage(out, msg)
                        }
                    }
                } catch (_: Throwable) {
                    handle.closeNow()
                }
            }

            // Heartbeat & probe deadline coroutine
            val hbJob = scope.launch(Dispatchers.IO) {
                var lastPingAt = System.currentTimeMillis()
                while (isActive && !closed.get() && !stopped.get()) {
                    delay(200L)
                    if (closed.get()) break
                    val now = System.currentTimeMillis()
                    val probeDeadline = probeDeadlineMs.get()
                    if (probeDeadline in 1 until now) {
                        handle.closeNow()
                        break
                    }
                    if (probeTrigger.tryReceive().isSuccess) {
                        val ok = runCatching {
                            writeMutex.withLock {
                                FrameCodec.writeControlMessage(
                                    out,
                                    ControlMessage.Ping(PingPayload(seqCounter.getAndIncrement(), now)),
                                )
                            }
                        }.isSuccess
                        if (!ok) {
                            handle.closeNow()
                            break
                        }
                    }
                    if (now - lastPingAt >= config.heartbeatIntervalMs) {
                        lastPingAt = now
                        val staleLimit = maxOf(600L, config.heartbeatIntervalMs * 3L)
                        if (now - lastActivityMs.get() > staleLimit) {
                            handle.closeNow()
                            break
                        }
                        val ok = runCatching {
                            writeMutex.withLock {
                                FrameCodec.writeControlMessage(
                                    out,
                                    ControlMessage.Ping(PingPayload(seqCounter.getAndIncrement(), now)),
                                )
                            }
                        }.isSuccess
                        if (!ok) {
                            handle.closeNow()
                            break
                        }
                    }
                }
            }

            // Reader loop
            try {
                while (!closed.get() && !stopped.get()) {
                    val msg = FrameCodec.readControlMessage(inp)
                    lastActivityMs.set(System.currentTimeMillis())
                    probeDeadlineMs.set(0L)

                    val currentlyPaired = pairedStore.isPaired(rId)
                    if (msg.requiresAuthentication && !currentlyPaired) {
                        outboundChan.trySend(
                            ControlMessage.Error(
                                ErrorPayload("UNAUTHENTICATED", "message '${msg.msgType}' requires pairing"),
                            ),
                        )
                        continue
                    }

                    if (!handleControlMessage(rId, tlsPeerFp, remoteListenAddr, msg, outboundChan)) {
                        break
                    }
                }
            } finally {
                writerJob.cancel()
                hbJob.cancel()
            }
        } catch (t: Throwable) {
            ready?.completeExceptionally(t)
        } finally {
            connHandle?.closeNow() ?: runCatching { socket.close() }
            val rId = peerId
            if (rId != null && connHandle != null) {
                var startReconnect = false
                val now = System.currentTimeMillis()
                val stillPaired = pairedStore.isPaired(rId)
                peersMutex.withLock {
                    val entry = peers[rId]
                    if (entry != null && entry.activeConn?.connId == connId) {
                        entry.activeConn = null
                        if (stillPaired && !entry.keyMismatchBlocked && !stopped.get()) {
                            entry.state = ConnectionState.RECONNECTING
                            startReconnect = true
                            emit(ArmadaEvent.PeerStateChanged(rId, ConnectionState.RECONNECTING))
                        } else {
                            entry.state = ConnectionState.DISCONNECTED
                            entry.pendingPairing = null
                            if (!stillPaired &&
                                !entry.isDiscoveryFresh(now, config.discoveryStaleTimeoutMs, config.mdnsLostGraceMs)
                            ) {
                                entry.reconnectWake.close()
                                peers.remove(rId)
                            }
                            emit(ArmadaEvent.PeerStateChanged(rId, ConnectionState.DISCONNECTED))
                        }
                    }
                }
                refreshSnapshot()
                if (startReconnect) {
                    spawnReconnectLoop(rId)
                }
            }
        }
    }

    private suspend fun handleControlMessage(
        peerId: String,
        tlsPeerFp: String,
        remoteListenAddr: HostPort,
        msg: ControlMessage,
        outbound: Channel<ControlMessage>,
    ): Boolean {
        when (msg) {
            is ControlMessage.Hello -> Unit
            is ControlMessage.Ping -> {
                outbound.trySend(ControlMessage.Pong(PongPayload(msg.payload.seq, msg.payload.sentAtMs)))
            }
            is ControlMessage.Pong -> Unit
            is ControlMessage.PairRequest -> {
                val req = msg.payload
                if (req.deviceId != peerId || !req.certFingerprint.equals(tlsPeerFp, ignoreCase = true)) {
                    outbound.trySend(ControlMessage.Error(ErrorPayload("KEY_MISMATCH", "pair_request identity mismatch")))
                    return false
                }
                val expectedSas = computeSas(identity.certFingerprint, tlsPeerFp)
                if (req.verificationCode != expectedSas) {
                    outbound.trySend(ControlMessage.Error(ErrorPayload("PROTOCOL_ERROR", "verification_code mismatch")))
                    return true
                }
                if (pairedStore.isPaired(peerId)) {
                    outbound.trySend(ControlMessage.PairResponse(PairResponsePayload(accepted = true, reason = null)))
                    return true
                }
                val pForm = peersMutex.withLock {
                    val entry = peers[peerId]
                    val ff = entry?.formFactor
                    entry?.pendingPairing = PendingPairInfo(
                        deviceId = peerId,
                        deviceName = req.deviceName,
                        deviceType = req.deviceType,
                        verificationCode = expectedSas,
                        certFingerprint = tlsPeerFp,
                        incoming = true,
                        formFactor = ff,
                    )
                    ff
                }
                emit(ArmadaEvent.PairingRequested(peerId, req.deviceName, req.deviceType, expectedSas, tlsPeerFp, pForm))
                refreshSnapshot()
            }
            is ControlMessage.PairResponse -> {
                val resp = msg.payload
                if (resp.accepted) {
                    val acceptedInfo = peersMutex.withLock {
                        val entry = peers[peerId] ?: return true
                        entry.pendingPairing = null
                        entry.state = ConnectionState.CONNECTED_AUTHENTICATED
                        Triple(
                            Triple(entry.deviceName, entry.deviceType, entry.tailscaleAddress),
                            entry.capabilities,
                            entry.formFactor,
                        )
                    }
                    val (base, devCaps, devForm) = acceptedInfo
                    val (devName, devType, tsAddr) = base
                    val now = System.currentTimeMillis()
                    pairedStore.upsert(
                        PairedDeviceRecord(
                            deviceId = peerId,
                            deviceName = devName,
                            deviceType = devType,
                            certFingerprint = tlsPeerFp,
                            knownAddresses = listOf(remoteListenAddr),
                            pairedAtMs = now,
                            lastSeenMs = now,
                            tailscaleAddress = tsAddr ?: remoteListenAddr.takeIf { isTailscaleHost(it.host) },
                            capabilities = devCaps,
                            formFactor = devForm,
                        ),
                    )
                    emit(ArmadaEvent.Paired(peerId, devName, devType, tlsPeerFp))
                    emit(ArmadaEvent.PeerStateChanged(peerId, ConnectionState.CONNECTED_AUTHENTICATED))
                    refreshSnapshot()
                    val bat = batteryProvider.current()
                    outbound.trySend(
                        ControlMessage.BatteryStatus(BatteryStatusPayload(bat.level, bat.isCharging, bat.isPresent)),
                    )
                } else {
                    peersMutex.withLock { peers[peerId]?.pendingPairing = null }
                    emit(ArmadaEvent.PairingRejected(peerId, resp.reason))
                    refreshSnapshot()
                }
            }
            is ControlMessage.Unpair -> {
                pairedStore.remove(peerId)
                val now = System.currentTimeMillis()
                var removedFromPeers = false
                peersMutex.withLock {
                    val entry = peers[peerId]
                    if (entry != null) {
                        entry.battery = null
                        entry.pendingPairing = null
                        entry.state = ConnectionState.DISCONNECTED
                        if (!entry.isDiscoveryFresh(now, config.discoveryStaleTimeoutMs, config.mdnsLostGraceMs)) {
                            entry.activeConn = null
                            entry.reconnectWake.close()
                            peers.remove(peerId)
                            removedFromPeers = true
                        }
                    }
                }
                emit(ArmadaEvent.Unpaired(peerId, msg.payload.reason))
                if (removedFromPeers) {
                    emit(ArmadaEvent.PeerStateChanged(peerId, ConnectionState.DISCONNECTED))
                }
                refreshSnapshot()
                return false
            }
            is ControlMessage.BatteryStatus -> {
                val b = BatteryState(msg.payload.level, msg.payload.isCharging, msg.payload.isPresent)
                peersMutex.withLock { peers[peerId]?.battery = b }
                emit(ArmadaEvent.BatteryUpdated(peerId, b))
                refreshSnapshot()
            }
            is ControlMessage.TextMessage -> {
                val tm = msg.payload
                if (!isValidMessageText(tm.text)) {
                    System.err.println("armada: dropping invalid text_message from $peerId (${tm.text.length} chars)")
                    return true
                }
                val rec = MessageRecord(
                    id = tm.messageId,
                    deviceId = peerId,
                    direction = MessageDirection.INCOMING,
                    text = tm.text,
                    timestampMs = System.currentTimeMillis(),
                )
                recordMessage(rec)
                emit(ArmadaEvent.MessageReceived(rec))
                refreshSnapshot()
            }
            is ControlMessage.ShareUrl -> {
                val s = msg.payload
                val normalizedUrl = validateAndNormalizeShareUrl(s.url)
                if (normalizedUrl == null) {
                    System.err.println("armada: dropping invalid share_url from $peerId")
                    return true
                }
                val rec = SharedUrlRecord(
                    shareId = s.shareId,
                    deviceId = peerId,
                    url = normalizedUrl,
                    title = normalizeShareTitle(s.title),
                    timestampMs = System.currentTimeMillis(),
                )
                emit(ArmadaEvent.UrlShared(rec))
            }
            is ControlMessage.CapabilitiesUpdated -> {
                val normCaps = normalizeCapabilities(msg.payload.capabilities)
                val normForm = msg.payload.formFactor?.normalizedOrNull()
                peersMutex.withLock {
                    val entry = peers[peerId]
                    if (entry != null) {
                        entry.capabilities = normCaps
                        if (normForm != null) {
                            entry.formFactor = normForm
                        }
                    }
                }
                if (pairedStore.isPaired(peerId)) {
                    pairedStore.recordMetadata(
                        deviceId = peerId,
                        deviceName = null,
                        capabilities = normCaps,
                        formFactor = normForm,
                    )
                }
                emit(ArmadaEvent.CapabilitiesUpdated(peerId, normCaps, normForm))
                refreshSnapshot()
            }
            is ControlMessage.SmsNotification -> {
                emit(ArmadaEvent.SmsNotificationReceived(peerId, msg.payload))
            }
            is ControlMessage.SmsNotificationDismissed -> {
                emit(ArmadaEvent.SmsNotificationDismissed(peerId, msg.payload))
            }
            is ControlMessage.SmsReply -> {
                val req = msg.payload
                if (!isValidSmsReplyText(req.body)) {
                    System.err.println("armada: dropping invalid sms_reply from $peerId")
                    outbound.trySend(
                        ControlMessage.SmsReplyResult(
                            SmsReplyResultPayload(
                                requestId = req.requestId,
                                threadKey = req.threadKey,
                                ok = false,
                                error = "SMS reply text must be non-blank and <= ${ProtocolConstants.MAX_TEXT_MESSAGE_BYTES} bytes",
                            ),
                        ),
                    )
                    return true
                }
                emit(ArmadaEvent.SmsReplyRequested(peerId, req))
            }
            is ControlMessage.SmsReplyResult -> {
                emit(ArmadaEvent.SmsReplyResult(peerId, msg.payload))
            }
            is ControlMessage.SmsConversationsRequest -> {
                emit(ArmadaEvent.SmsConversationsRequested(peerId, msg.payload))
            }
            is ControlMessage.SmsConversationsResponse -> {
                emit(ArmadaEvent.SmsConversationsReceived(peerId, msg.payload))
            }
            is ControlMessage.SmsMessagesRequest -> {
                emit(ArmadaEvent.SmsMessagesRequested(peerId, msg.payload))
            }
            is ControlMessage.SmsMessagesResponse -> {
                emit(ArmadaEvent.SmsMessagesReceived(peerId, msg.payload))
            }
            is ControlMessage.FileOffer -> {
                val offer = msg.payload
                val (snap, token) = transfers.registerIncoming(offer.transferId, peerId, tlsPeerFp, offer.items)
                emit(ArmadaEvent.TransferOffered(snap))
                refreshSnapshot()
                outbound.trySend(
                    ControlMessage.FileAccept(
                        FileAcceptPayload(
                            transferId = offer.transferId,
                            accepted = true,
                            authToken = token,
                            reason = null,
                        ),
                    ),
                )
                val pollMs = minOf(1000L, maxOf(50L, config.transferIdleTimeoutMs / 2L))
                scope.launch(Dispatchers.IO) {
                    while (isActive && !stopped.get()) {
                        delay(pollMs)
                        val idle = transfers.incomingIdleCheck(
                            offer.transferId,
                            System.currentTimeMillis(),
                            config.transferIdleTimeoutMs,
                        ) ?: break
                        if (idle) {
                            transfers.failIncoming(offer.transferId, "timed out waiting for data stream")?.let { failed ->
                                emit(ArmadaEvent.TransferFailed(failed))
                                refreshSnapshot()
                            }
                            break
                        }
                    }
                }
            }
            is ControlMessage.FileAccept -> {
                val acc = msg.payload
                if (!acc.accepted) {
                    transfers.finishOutgoing(acc.transferId, TransferStatus.FAILED, acc.reason ?: "rejected")?.let {
                        emit(ArmadaEvent.TransferFailed(it))
                        refreshSnapshot()
                    }
                    return true
                }
                val token = acc.authToken ?: return true
                val exec = transfers.takeOutgoingForExecution(acc.transferId) ?: return true
                val (cancelled, items, _) = exec
                scope.launch(Dispatchers.IO) {
                    executeOutgoingTransfer(acc.transferId, remoteListenAddr, token, items, cancelled, outbound)
                }
            }
            is ControlMessage.FileProgress -> Unit
            is ControlMessage.FileCancel -> {
                transfers.cancelTransfer(msg.payload.transferId, msg.payload.reason ?: "cancelled_by_peer")?.let { (_, snap) ->
                    emit(ArmadaEvent.TransferCancelled(snap))
                    refreshSnapshot()
                }
            }
            is ControlMessage.FileComplete -> {
                if (!msg.payload.success) {
                    transfers.failIncoming(msg.payload.transferId, msg.payload.error ?: "sender failed")?.let {
                        emit(ArmadaEvent.TransferFailed(it))
                        refreshSnapshot()
                    }
                }
            }
            is ControlMessage.Error -> {
                if (msg.payload.code == "KEY_MISMATCH") {
                    emit(ArmadaEvent.SecurityError(peerId, remoteListenAddr, msg.payload.code, msg.payload.message))
                    return false
                }
            }
        }
        return true
    }

    private suspend fun executeOutgoingTransfer(
        transferId: String,
        remoteAddr: HostPort,
        authToken: String,
        items: List<Pair<com.gammagamma.armada.transfer.TransferItemInfo, FileInputSource>>,
        cancelled: AtomicBoolean,
        outbound: Channel<ControlMessage>,
    ) {
        var errorMsg: String? = null
        for ((item, src) in items) {
            if (cancelled.get()) {
                errorMsg = "cancelled"
                break
            }
            var dataSock: SSLSocket? = null
            try {
                dataSock = tlsCtx.connect(
                    InetSocketAddress(remoteAddr.host, remoteAddr.port),
                    timeoutMs = 5000,
                    sendBufferSize = 262_144,
                )
                transfers.attachOutgoingSocket(transferId, dataSock)
                DataStreamIo.streamSendFile(
                    socket = dataSock,
                    transferId = transferId,
                    fileId = item.fileId,
                    authToken = authToken,
                    source = src,
                    cancelled = cancelled,
                    idleTimeoutMs = config.transferIdleTimeoutMs,
                ) { sent, total ->
                    transfers.updateOutgoingProgress(transferId, item.fileId, sent, false)?.let {
                        emit(ArmadaEvent.TransferProgress(it))
                        refreshSnapshot()
                    }
                    outbound.trySend(
                        ControlMessage.FileProgress(FileProgressPayload(transferId, item.fileId, sent, total)),
                    )
                }
                transfers.updateOutgoingProgress(transferId, item.fileId, item.size, true)?.let {
                    emit(ArmadaEvent.TransferProgress(it))
                    refreshSnapshot()
                }
            } catch (_: CancellationException) {
                errorMsg = "cancelled"
                break
            } catch (t: Throwable) {
                if (cancelled.get()) {
                    errorMsg = "cancelled"
                } else {
                    errorMsg = t.message ?: t::class.java.simpleName
                }
                break
            } finally {
                if (dataSock != null) {
                    transfers.detachOutgoingSocket(transferId, dataSock)
                    runCatching { dataSock.close() }
                }
            }
        }

        if (cancelled.get()) {
            outbound.trySend(ControlMessage.FileCancel(FileCancelPayload(transferId, "cancelled_by_sender")))
            val existing = transfers.getSnapshot(transferId)
            if (existing?.status != TransferStatus.CANCELLED) {
                transfers.cancelTransfer(transferId, "cancelled_by_sender")?.let { (_, snap) ->
                    emit(ArmadaEvent.TransferCancelled(snap))
                }
            }
            refreshSnapshot()
            return
        }

        if (errorMsg == null) {
            transfers.finishOutgoing(transferId, TransferStatus.COMPLETED)?.let { snap ->
                outbound.trySend(ControlMessage.FileComplete(FileCompletePayload(transferId, true, null)))
                emit(ArmadaEvent.TransferCompleted(snap))
            }
        } else {
            transfers.finishOutgoing(transferId, TransferStatus.FAILED, errorMsg)?.let { snap ->
                outbound.trySend(ControlMessage.FileComplete(FileCompletePayload(transferId, false, errorMsg)))
                emit(ArmadaEvent.TransferFailed(snap))
            }
        }
        refreshSnapshot()
    }

    private suspend fun handleInboundDataStream(
        socket: SSLSocket,
        inp: DataInputStream,
        out: DataOutputStream,
        tlsPeerFp: String,
    ) {
        try {
            val (transferId, fileId, receivedBytes, savedPath) = DataStreamIo.streamReceiveFile(
                socket = socket,
                inp = inp,
                out = out,
                outputSink = outputSink,
                registry = transfers,
                tlsPeerFp = tlsPeerFp,
                idleTimeoutMs = config.transferIdleTimeoutMs,
                onProgress = { tid, fid, received, _ ->
                    transfers.updateIncomingProgress(tid, fid, received, false, null)?.let { snap ->
                        emit(ArmadaEvent.TransferProgress(snap))
                        refreshSnapshot()
                    }
                },
                onFailed = { snap ->
                    emit(ArmadaEvent.TransferFailed(snap))
                    refreshSnapshot()
                },
            )
            transfers.updateIncomingProgress(transferId, fileId, receivedBytes, true, savedPath)?.let { snap ->
                if (snap.status == TransferStatus.COMPLETED) {
                    emit(ArmadaEvent.TransferCompleted(snap))
                } else {
                    emit(ArmadaEvent.TransferProgress(snap))
                }
                refreshSnapshot()
            }
        } catch (_: CancellationException) {
            // Cancelled cleanly
        } catch (_: Throwable) {
            // Cleaned up and reported inside streamReceiveFile
        } finally {
            runCatching { socket.close() }
        }
    }

    private fun spawnReconnectLoop(deviceId: String) {
        if (!reconnectActive.add(deviceId)) return
        scope.launch(Dispatchers.IO) {
            try {
                var attempt = 0
                while (isActive && !stopped.get() && pairedStore.isPaired(deviceId)) {
                    val rec = pairedStore.get(deviceId)
                    val (alreadyConn, blocked, wakeChan, candidates) = peersMutex.withLock {
                        val p = peers[deviceId] ?: return@withLock null
                        val cands = sortCandidateAddresses(
                            discovered = p.discoveredAddrs,
                            known = rec?.knownAddresses ?: emptyList(),
                            tailscaleAddr = p.tailscaleAddress ?: rec?.tailscaleAddress,
                            allowTailscale = enableTailscale,
                        )
                        Tuple4(
                            p.state == ConnectionState.CONNECTED_AUTHENTICATED,
                            p.keyMismatchBlocked,
                            p.reconnectWake,
                            cands,
                        )
                    } ?: break

                    if (alreadyConn || blocked) break

                    var connected = false
                    for (addr in candidates) {
                        if (stopped.get() || !pairedStore.isPaired(deviceId)) break
                        try {
                            connectOutboundAndHello(addr)
                            connected = true
                            break
                        } catch (_: Throwable) {
                            // Try next address
                        }
                    }
                    if (connected) break

                    val mult = 1L shl min(attempt, 10)
                    val rawMs = min(config.maxBackoffMs, config.baseBackoffMs * mult)
                    val jitter = if (rawMs > 20L) Random.nextLong(0L, rawMs / 5L + 1L) else 0L
                    val sleepMs = rawMs + jitter
                    attempt += 1

                    val woken = kotlinx.coroutines.withTimeoutOrNull(sleepMs) {
                        wakeChan.receive()
                        true
                    } ?: false
                    if (woken) attempt = 0
                }
            } finally {
                reconnectActive.remove(deviceId)
            }
        }
    }
}

private data class Tuple4<A, B, C, D>(val first: A, val second: B, val third: C, val fourth: D)
private data class Tuple6<A, B, C, D, E, F>(
    val first: A,
    val second: B,
    val third: C,
    val fourth: D,
    val fifth: E,
    val sixth: F,
)
private class PendingAcceptSnapshot(
    val outbound: Channel<ControlMessage>,
    val listenAddr: HostPort,
    val remoteFp: String,
    val devName: String,
    val devType: DeviceType,
    val tsAddr: HostPort?,
    val capabilities: List<String>?,
    val formFactor: FormFactor?,
)
