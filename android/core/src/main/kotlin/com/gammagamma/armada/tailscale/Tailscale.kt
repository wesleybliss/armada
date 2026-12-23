package com.gammagamma.armada.tailscale

import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.ProtocolConstants
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.NetworkInterface

const val MAX_TAILSCALE_PROBE_PEERS: Int = 256

private val TAILSCALE_DNS_V4_BYTES = byteArrayOf(100, 100, 100, 100)
private val TAILSCALE_DNS_V6_BYTES = byteArrayOf(
    0xfd.toByte(), 0x7a, 0x11, 0x5c, 0xa1.toByte(), 0xe0.toByte(), 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0x53,
)

fun isTailscaleIpv4(addr: InetAddress): Boolean {
    if (addr !is Inet4Address) return false
    val b = addr.address
    if (b.size != 4) return false
    if ((b[0].toInt() and 0xFF) != 100 || (b[1].toInt() and 0xC0) != 64) return false
    return !b.contentEquals(TAILSCALE_DNS_V4_BYTES)
}

fun isTailscaleIpv6(addr: InetAddress): Boolean {
    if (addr !is Inet6Address) return false
    val b = addr.address
    if (b.size != 16) return false
    if (b[0] != 0xfd.toByte() ||
        b[1] != 0x7a.toByte() ||
        b[2] != 0x11.toByte() ||
        b[3] != 0x5c.toByte() ||
        b[4] != 0xa1.toByte() ||
        b[5] != 0xe0.toByte()
    ) {
        return false
    }
    return !b.contentEquals(TAILSCALE_DNS_V6_BYTES)
}

fun isTailscaleIp(addr: InetAddress): Boolean = isTailscaleIpv4(addr) || isTailscaleIpv6(addr)

fun isTailscaleDnsIp(addr: InetAddress): Boolean {
    val b = addr.address
    return b.contentEquals(TAILSCALE_DNS_V4_BYTES) || b.contentEquals(TAILSCALE_DNS_V6_BYTES)
}

fun parseNumericIp(raw: String): InetAddress? {
    val clean = raw.trim().removePrefix("[").removeSuffix("]").substringBefore('%')
    if (clean.isEmpty()) return null
    val ipv4Parts = clean.split('.')
    if (ipv4Parts.size == 4 && ipv4Parts.all { it.isNotEmpty() && it.length <= 3 && it.all { ch -> ch in '0'..'9' } }) {
        val octets = ByteArray(4)
        for (i in 0 until 4) {
            val v = ipv4Parts[i].toIntOrNull() ?: return null
            if (v !in 0..255) return null
            octets[i] = v.toByte()
        }
        return runCatching { InetAddress.getByAddress(octets) }.getOrNull()
    }
    if (clean.contains(':') && clean.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == ':' || it == '.' }) {
        return runCatching { InetAddress.getByName(clean) }.getOrNull()
    }
    return null
}

fun isTailscaleHost(host: String): Boolean {
    val addr = parseNumericIp(host) ?: return false
    return isTailscaleIp(addr)
}

@Serializable
enum class ConnectionTransport {
    @SerialName("lan")
    LAN,

    @SerialName("tailscale")
    TAILSCALE,

    @SerialName("relay")
    RELAY;

    fun priorityRank(): Int = when (this) {
        LAN -> 0
        TAILSCALE -> 1
        RELAY -> 2
    }

    companion object {
        fun fromHost(host: String): ConnectionTransport =
            if (isTailscaleHost(host)) TAILSCALE else LAN
    }
}

data class TailscalePeer(
    val ip: String,
    val hostName: String = ip,
    val dnsName: String? = null,
    val online: Boolean = true,
    val active: Boolean = false,
)

@Serializable
data class TailscaleStatus(
    val enabled: Boolean = true,
    val available: Boolean = false,
    @SerialName("self_ip") val selfIp: String? = null,
    @SerialName("dns_name") val dnsName: String? = null,
    @SerialName("magic_dns_suffix") val magicDnsSuffix: String? = null,
    @SerialName("online_peer_count") val onlinePeerCount: Int = 0,
)

data class TailscaleSnapshot(
    val available: Boolean = false,
    val selfIp: String? = null,
    val dnsName: String? = null,
    val magicDnsSuffix: String? = null,
    val peers: List<TailscalePeer> = emptyList(),
    val probeTargets: List<HostPort> = emptyList(),
) {
    fun toStatus(enabled: Boolean): TailscaleStatus {
        if (!enabled) {
            return TailscaleStatus(enabled = false)
        }
        return TailscaleStatus(
            enabled = true,
            available = available,
            selfIp = selfIp,
            dnsName = dnsName,
            magicDnsSuffix = magicDnsSuffix,
            onlinePeerCount = peers.size,
        )
    }

    fun effectiveProbeTargets(defaultUdpPort: Int): List<HostPort> {
        val out = linkedSetOf<HostPort>()
        if (probeTargets.isNotEmpty()) {
            out.addAll(probeTargets)
            return out.toList()
        }
        if (defaultUdpPort !in 1..65535) return emptyList()
        for (peer in peers) {
            if (!peer.online) continue
            out.add(HostPort(peer.ip, defaultUdpPort))
        }
        return out.toList()
    }
}

interface TailscaleProvider {
    fun start(onChange: () -> Unit = {}) {}
    fun stop() {}
    suspend fun query(): TailscaleSnapshot
}

object NoopTailscaleProvider : TailscaleProvider {
    override suspend fun query(): TailscaleSnapshot = TailscaleSnapshot()
}

class StaticTailscaleProvider(
    initial: TailscaleSnapshot = TailscaleSnapshot(),
) : TailscaleProvider {
    private val state = MutableStateFlow(initial)

    @Volatile
    private var onChangeCallback: (() -> Unit)? = null

    override fun start(onChange: () -> Unit) {
        onChangeCallback = onChange
    }

    override fun stop() {
        onChangeCallback = null
    }

    fun set(snapshot: TailscaleSnapshot) {
        state.value = snapshot
        onChangeCallback?.invoke()
    }

    override suspend fun query(): TailscaleSnapshot = state.value
}

object JvmTailscaleProvider : TailscaleProvider {
    override suspend fun query(): TailscaleSnapshot = withContext(Dispatchers.IO) {
        detectLocalTailscaleInterface()
    }
}

fun detectLocalTailscaleInterface(): TailscaleSnapshot {
    val ifaces = runCatching { NetworkInterface.getNetworkInterfaces() }.getOrNull()
        ?: return TailscaleSnapshot()
    var fallbackIp: String? = null
    while (ifaces.hasMoreElements()) {
        val nif = ifaces.nextElement()
        val up = runCatching { nif.isUp && !nif.isLoopback }.getOrDefault(false)
        if (!up) continue
        val addrs = nif.inetAddresses
        while (addrs.hasMoreElements()) {
            val addr = addrs.nextElement()
            if (isTailscaleIpv4(addr)) {
                val ip = addr.hostAddress ?: continue
                if (nif.name.startsWith("tailscale") || nif.name.startsWith("utun") || nif.name.startsWith("tun")) {
                    return TailscaleSnapshot(available = true, selfIp = ip)
                }
                if (fallbackIp == null) {
                    fallbackIp = ip
                }
            }
        }
    }
    return if (fallbackIp != null) {
        TailscaleSnapshot(available = true, selfIp = fallbackIp)
    } else {
        TailscaleSnapshot()
    }
}

/**
 * Pure parser for Android VPN LinkProperties fields so detection and peer extraction
 * can be tested cleanly on the JVM without Android framework mocks.
 */
fun parseTailscaleLinkProperties(
    linkAddresses: List<InetAddress>,
    dnsAddresses: List<InetAddress>,
    domains: String?,
    ipv4HostRoutes: List<InetAddress>,
): TailscaleSnapshot {
    val selfV4 = linkAddresses.firstOrNull { isTailscaleIpv4(it) }
    val hasTsAddr = selfV4 != null || linkAddresses.any { isTailscaleIpv6(it) }
    val hasTsDns = dnsAddresses.any { isTailscaleDnsIp(it) }
    if (!hasTsAddr && !hasTsDns) {
        return TailscaleSnapshot()
    }

    val selfIp = selfV4?.hostAddress
    val suffix = domains
        ?.split(' ', ',', ';')
        ?.map { it.trim().trim('.') }
        ?.firstOrNull { it.isNotEmpty() }

    val peers = linkedMapOf<String, TailscalePeer>()
    for (routeAddr in ipv4HostRoutes) {
        if (!isTailscaleIpv4(routeAddr)) continue
        val ip = routeAddr.hostAddress ?: continue
        if (ip == selfIp) continue
        if (!peers.containsKey(ip)) {
            peers[ip] = TailscalePeer(ip = ip, hostName = ip, online = true)
            if (peers.size >= MAX_TAILSCALE_PROBE_PEERS) break
        }
    }

    return TailscaleSnapshot(
        available = true,
        selfIp = selfIp,
        dnsName = null,
        magicDnsSuffix = suffix,
        peers = peers.values.toList(),
    )
}

/**
 * Deduplicate and order connection addresses:
 * discovered LAN -> remembered LAN -> discovered Tailscale -> remembered Tailscale -> stored Tailscale address.
 */
fun sortCandidateAddresses(
    discovered: List<HostPort>,
    known: List<HostPort>,
    tailscaleAddr: HostPort?,
    allowTailscale: Boolean,
): List<HostPort> {
    val lan = mutableListOf<HostPort>()
    val ts = mutableListOf<HostPort>()
    val seen = linkedSetOf<HostPort>()

    for (addr in discovered + known) {
        if (!seen.add(addr)) continue
        if (isTailscaleHost(addr.host)) {
            if (allowTailscale) ts.add(addr)
        } else {
            lan.add(addr)
        }
    }

    if (allowTailscale && tailscaleAddr != null && seen.add(tailscaleAddr)) {
        if (isTailscaleHost(tailscaleAddr.host)) {
            ts.add(tailscaleAddr)
        } else {
            lan.add(tailscaleAddr)
        }
    }

    return lan + ts
}

fun validateConnectTargetSyntax(
    raw: String,
    defaultPort: Int = ProtocolConstants.DEFAULT_TCP_PORT,
) {
    val trimmed = raw.trim()
    require(trimmed.isNotEmpty()) { "address cannot be empty" }
    require(trimmed.none { it.isWhitespace() || Character.isISOControl(it.code) }) {
        "address must not contain whitespace or control characters"
    }
    if (parseNumericIp(trimmed) != null) return
    val (host, port) = splitHostAndPort(trimmed, defaultPort)
    require(port in 1..65535) { "port must be 1..=65535" }
    if (parseNumericIp(host) != null) return
    require(host.all { it.isLetterOrDigit() || it == '-' || it == '.' || it == '_' }) {
        "invalid host '$host' in address '$trimmed'"
    }
}

suspend fun resolveConnectTarget(
    raw: String,
    defaultPort: Int = ProtocolConstants.DEFAULT_TCP_PORT,
    magicDnsSuffix: String? = null,
): HostPort {
    val trimmed = raw.trim()
    require(trimmed.isNotEmpty()) { "address cannot be empty" }

    parseNumericIp(trimmed)?.let { ip ->
        val host = (ip.hostAddress ?: trimmed).substringBefore('%')
        return HostPort(host, defaultPort)
    }

    val (host, port) = splitHostAndPort(trimmed, defaultPort)
    parseNumericIp(host)?.let { ip ->
        val clean = (ip.hostAddress ?: host).substringBefore('%')
        return HostPort(clean, port)
    }

    lookupHostPreferV4(host, port)?.let { return it }

    if (!host.contains('.')) {
        val cleanSuffix = magicDnsSuffix?.trim()?.trim('.')?.takeIf { it.isNotEmpty() }
        if (cleanSuffix != null) {
            lookupHostPreferV4("$host.$cleanSuffix", port)?.let { return it }
        }
    }

    throw IllegalArgumentException("could not resolve address '$trimmed'")
}

private fun splitHostAndPort(trimmed: String, defaultPort: Int): Pair<String, Int> {
    if (trimmed.startsWith('[')) {
        val close = trimmed.indexOf(']')
        require(close > 1) { "invalid address '$trimmed'" }
        val host = trimmed.substring(1, close)
        val rest = trimmed.substring(close + 1)
        if (rest.isEmpty()) return host to defaultPort
        require(rest.startsWith(':')) { "invalid address '$trimmed'" }
        val port = rest.substring(1).toIntOrNull()
            ?: throw IllegalArgumentException("invalid port in '$trimmed'")
        require(port in 1..65535) { "invalid port in '$trimmed'" }
        return host to port
    }

    val lastColon = trimmed.lastIndexOf(':')
    val (host, port) = if (lastColon > 0) {
        val h = trimmed.substring(0, lastColon)
        require(!h.contains(':')) { "invalid IPv6/host address '$trimmed'" }
        val p = trimmed.substring(lastColon + 1).toIntOrNull()
            ?: throw IllegalArgumentException("invalid port in '$trimmed'")
        require(p in 1..65535) { "invalid port in '$trimmed'" }
        h to p
    } else {
        require(lastColon < 0) { "invalid address '$trimmed'" }
        trimmed to defaultPort
    }

    val cleanHost = host.trim().trimEnd('.')
    require(cleanHost.isNotEmpty()) { "invalid address '$trimmed'" }
    return cleanHost to port
}

private suspend fun lookupHostPreferV4(host: String, port: Int): HostPort? =
    withContext(Dispatchers.IO) {
        withTimeoutOrNull(4_000L) {
            val addrs = runCatching { InetAddress.getAllByName(host) }.getOrNull() ?: return@withTimeoutOrNull null
            val picked = addrs.firstOrNull { it is Inet4Address } ?: addrs.firstOrNull() ?: return@withTimeoutOrNull null
            HostPort.fromInet(picked, port)
        }
    }
