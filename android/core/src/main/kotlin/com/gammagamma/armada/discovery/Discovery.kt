package com.gammagamma.armada.discovery

import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.protocol.UdpDiscoveryPacket
import com.gammagamma.armada.protocol.UdpPacketKind
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.util.concurrent.ConcurrentHashMap

@Serializable
enum class DiscoverySource {
    @SerialName("mdns")
    MDNS,
    @SerialName("udp")
    UDP,
}

data class DiscoveredDevice(
    val deviceId: String,
    val deviceName: String,
    val deviceType: DeviceType,
    val addr: HostPort,
    val fpPrefix: String,
    val source: DiscoverySource,
)

sealed interface DiscoveryEvent {
    data class Found(val device: DiscoveredDevice) : DiscoveryEvent
    data class Lost(val deviceId: String, val source: DiscoverySource) : DiscoveryEvent
}

interface MdnsDiscoveryProvider {
    fun start(
        deviceId: String,
        deviceName: String,
        deviceType: DeviceType,
        tcpPort: Int,
        fpPrefix: String,
        onEvent: (DiscoveryEvent) -> Unit,
    )

    fun refresh() {}
    fun stop()
}

object NoopMdnsProvider : MdnsDiscoveryProvider {
    override fun start(
        deviceId: String,
        deviceName: String,
        deviceType: DeviceType,
        tcpPort: Int,
        fpPrefix: String,
        onEvent: (DiscoveryEvent) -> Unit,
    ) = Unit

    override fun stop() = Unit
}

class UdpDiscoveryEngine(
    private val deviceId: String,
    private val deviceName: String,
    private val deviceType: DeviceType,
    private val tcpPort: Int,
    private val udpPort: Int,
    private val fpPrefix: String,
    private val broadcastIntervalMs: Long,
    private val unicastTargets: List<HostPort>,
    private val onEvent: (DiscoveryEvent) -> Unit,
) {
    private var socket: DatagramSocket? = null
    private var recvJob: Job? = null
    private var sendJob: Job? = null
    private val probeChannel = Channel<Unit>(Channel.CONFLATED)

    @Volatile
    var localPort: Int = 0
        private set

    fun start(scope: CoroutineScope) {
        val sock = DatagramSocket(null).apply {
            reuseAddress = true
            broadcast = true
            bind(InetSocketAddress(InetAddress.getByName("0.0.0.0"), udpPort))
        }
        socket = sock
        localPort = sock.localPort

        recvJob = scope.launch(Dispatchers.IO) {
            val buf = ByteArray(4096)
            val rateLimit = ConcurrentHashMap<String, Long>()
            while (isActive && !sock.isClosed) {
                try {
                    val packet = DatagramPacket(buf, buf.size)
                    sock.receive(packet)
                    val jsonStr = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                    val pkt = runCatching { ArmadaJson.decodeFromString<UdpDiscoveryPacket>(jsonStr) }.getOrNull()
                        ?: continue
                    if (pkt.magic != ProtocolConstants.UDP_MAGIC || pkt.v != ProtocolConstants.PROTOCOL_VERSION) {
                        continue
                    }
                    if (pkt.deviceId == deviceId) {
                        continue
                    }
                    val senderAddr = packet.address ?: continue
                    val peerHostPort = HostPort.fromInet(senderAddr, pkt.tcpPort)
                    onEvent(
                        DiscoveryEvent.Found(
                            DiscoveredDevice(
                                deviceId = pkt.deviceId,
                                deviceName = pkt.deviceName,
                                deviceType = pkt.deviceType,
                                addr = peerHostPort,
                                fpPrefix = pkt.fpPrefix,
                                source = DiscoverySource.UDP,
                            ),
                        ),
                    )

                    if ((pkt.kind == UdpPacketKind.ANNOUNCE || pkt.kind == UdpPacketKind.PROBE) && pkt.replyPort in 1..65535) {
                        val key = "${senderAddr.hostAddress}:${pkt.deviceId}"
                        val now = System.currentTimeMillis()
                        val prev = rateLimit[key] ?: 0L
                        if (now - prev >= 2000L) {
                            rateLimit[key] = now
                            val resp = UdpDiscoveryPacket(
                                kind = UdpPacketKind.RESPONSE,
                                deviceId = deviceId,
                                deviceName = deviceName,
                                deviceType = deviceType,
                                tcpPort = tcpPort,
                                replyPort = localPort,
                                fpPrefix = fpPrefix,
                            )
                            val bytes = ArmadaJson.encodeToString(resp).toByteArray(Charsets.UTF_8)
                            runCatching {
                                sock.send(DatagramPacket(bytes, bytes.size, senderAddr, pkt.replyPort))
                            }
                        }
                    }
                } catch (_: Throwable) {
                    if (sock.isClosed || !isActive) break
                    delay(100)
                }
            }
        }

        sendJob = scope.launch(Dispatchers.IO) {
            sendBurst(sock, UdpPacketKind.ANNOUNCE)
            while (isActive && !sock.isClosed) {
                val triggered = kotlinx.coroutines.withTimeoutOrNull(broadcastIntervalMs) {
                    probeChannel.receive()
                    true
                } ?: false
                if (!isActive || sock.isClosed) break
                sendBurst(sock, if (triggered) UdpPacketKind.PROBE else UdpPacketKind.ANNOUNCE)
            }
        }
    }

    fun triggerProbe() {
        probeChannel.trySend(Unit)
    }

    fun stop() {
        recvJob?.cancel()
        sendJob?.cancel()
        runCatching { socket?.close() }
        probeChannel.close()
    }

    private fun sendBurst(sock: DatagramSocket, kind: UdpPacketKind) {
        val pkt = UdpDiscoveryPacket(
            kind = kind,
            deviceId = deviceId,
            deviceName = deviceName,
            deviceType = deviceType,
            tcpPort = tcpPort,
            replyPort = localPort,
            fpPrefix = fpPrefix,
        )
        val bytes = ArmadaJson.encodeToString(pkt).toByteArray(Charsets.UTF_8)
        val targets = linkedSetOf<InetSocketAddress>()

        if (udpPort != 0) {
            targets.add(InetSocketAddress(InetAddress.getByName("255.255.255.255"), udpPort))
            runCatching {
                val ifaces = NetworkInterface.getNetworkInterfaces()
                while (ifaces.hasMoreElements()) {
                    val nif = ifaces.nextElement()
                    if (!nif.isUp || nif.isLoopback) continue
                    for (ia in nif.interfaceAddresses) {
                        val bcast = ia.broadcast
                        if (bcast is Inet4Address) {
                            targets.add(InetSocketAddress(bcast, udpPort))
                        }
                    }
                }
            }
        }

        for (u in unicastTargets) {
            runCatching {
                targets.add(InetSocketAddress(InetAddress.getByName(u.host), u.port))
            }
        }

        for (target in targets) {
            runCatching {
                sock.send(DatagramPacket(bytes, bytes.size, target))
            }
        }
    }
}
