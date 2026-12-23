package com.gammagamma.armada.store

import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.tailscale.ConnectionTransport
import com.gammagamma.armada.tailscale.isTailscaleHost
import com.gammagamma.armada.tailscale.validateConnectTargetSyntax
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import java.util.UUID

const val MAX_ACCESS_METHODS: Int = 16
const val MAX_ACCESS_LABEL_CHARS: Int = 64
const val AUTO_LAN_ROUTE_ID: String = "auto:lan"
const val AUTO_TAILSCALE_ROUTE_ID: String = "auto:tailscale"
const val RELAY_ROUTE_PREFIX: String = "relay:"

@Serializable
enum class AccessMethodKind {
    @SerialName("lan")
    LAN,

    @SerialName("tailscale")
    TAILSCALE,

    @SerialName("custom")
    CUSTOM,

    @SerialName("relay")
    RELAY;

    fun transport(): ConnectionTransport = when (this) {
        LAN -> ConnectionTransport.LAN
        TAILSCALE -> ConnectionTransport.TAILSCALE
        CUSTOM -> ConnectionTransport.LAN
        RELAY -> ConnectionTransport.RELAY
    }
}

@Serializable
data class AccessMethod(
    val id: String = "",
    val kind: AccessMethodKind,
    val label: String? = null,
    val address: String? = null,
    @SerialName("relay_device_id") val relayDeviceId: String? = null,
    val enabled: Boolean = true,
)

@Serializable
data class PeerAccessConfig(
    @SerialName("access_methods") val accessMethods: List<AccessMethod> = emptyList(),
    @SerialName("preferred_access_method_id") val preferredAccessMethodId: String? = null,
    @SerialName("allow_auto_lan") val allowAutoLan: Boolean = true,
    @SerialName("allow_auto_tailscale") val allowAutoTailscale: Boolean = true,
    @SerialName("allow_auto_relay") val allowAutoRelay: Boolean = true,
) {
    fun normalizeAndValidate(
        localDeviceId: String,
        targetDeviceId: String,
        pairedIds: Set<String>,
    ): PeerAccessConfig {
        require(accessMethods.size <= MAX_ACCESS_METHODS) {
            "at most $MAX_ACCESS_METHODS access methods are allowed per device"
        }

        val seenIds = mutableSetOf<String>()
        val normalized = mutableListOf<AccessMethod>()

        for (method in accessMethods) {
            val id = method.id.trim().ifEmpty { UUID.randomUUID().toString() }
            require(
                id != AUTO_LAN_ROUTE_ID &&
                    id != AUTO_TAILSCALE_ROUTE_ID &&
                    !id.startsWith(RELAY_ROUTE_PREFIX),
            ) { "reserved access method id '$id'" }
            require(seenIds.add(id)) { "duplicate access method id '$id'" }

            val cleanLabel = method.label
                ?.map { if (Character.isISOControl(it.code)) ' ' else it }
                ?.joinToString("")
                ?.trim()
                ?.take(MAX_ACCESS_LABEL_CHARS)
                ?.takeIf { it.isNotEmpty() }

            when (method.kind) {
                AccessMethodKind.LAN, AccessMethodKind.TAILSCALE, AccessMethodKind.CUSTOM -> {
                    val addr = method.address?.trim()?.takeIf { it.isNotEmpty() }
                        ?: throw IllegalArgumentException("direct access method requires an address")
                    validateConnectTargetSyntax(addr, ProtocolConstants.DEFAULT_TCP_PORT)
                    normalized.add(
                        AccessMethod(
                            id = id,
                            kind = method.kind,
                            label = cleanLabel,
                            address = addr,
                            relayDeviceId = null,
                            enabled = method.enabled,
                        ),
                    )
                }
                AccessMethodKind.RELAY -> {
                    val rid = method.relayDeviceId?.trim()?.takeIf { it.isNotEmpty() }
                        ?: throw IllegalArgumentException("relay access method requires a relay_device_id")
                    require(rid != localDeviceId) { "cannot relay a device through this machine itself" }
                    require(rid != targetDeviceId) { "cannot relay a device through itself" }
                    require(pairedIds.contains(rid)) { "relay device '$rid' is not paired" }
                    normalized.add(
                        AccessMethod(
                            id = id,
                            kind = AccessMethodKind.RELAY,
                            label = cleanLabel,
                            address = null,
                            relayDeviceId = rid,
                            enabled = method.enabled,
                        ),
                    )
                }
            }
        }

        val cleanPref = preferredAccessMethodId?.trim()?.let { pref ->
            when {
                pref.isEmpty() || pref == "auto" -> null
                pref == AUTO_LAN_ROUTE_ID || pref == AUTO_TAILSCALE_ROUTE_ID -> pref
                pref.startsWith(RELAY_ROUTE_PREFIX) -> {
                    val rid = pref.removePrefix(RELAY_ROUTE_PREFIX)
                    if (rid.isNotEmpty() &&
                        rid != localDeviceId &&
                        rid != targetDeviceId &&
                        pairedIds.contains(rid)
                    ) {
                        pref
                    } else {
                        null
                    }
                }
                normalized.any { it.id == pref && it.enabled } -> pref
                else -> null
            }
        }

        return PeerAccessConfig(
            accessMethods = normalized,
            preferredAccessMethodId = cleanPref,
            allowAutoLan = allowAutoLan,
            allowAutoTailscale = allowAutoTailscale,
            allowAutoRelay = allowAutoRelay,
        )
    }
}

sealed interface PlannedRoute {
    val methodId: String
    val transportHint: ConnectionTransport

    data class Direct(
        val addrStr: String,
        val resolved: HostPort?,
        override val methodId: String,
        val kind: AccessMethodKind,
        override val transportHint: ConnectionTransport,
    ) : PlannedRoute

    data class Relay(
        val relayDeviceId: String,
        override val methodId: String,
    ) : PlannedRoute {
        override val transportHint: ConnectionTransport = ConnectionTransport.RELAY
    }
}

private fun parseLiteralHostPort(raw: String): HostPort? = runCatching {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    val hasExplicitPort = if (trimmed.startsWith('[')) {
        val close = trimmed.indexOf(']')
        close > 1 && close + 1 < trimmed.length && trimmed[close + 1] == ':'
    } else {
        val first = trimmed.indexOf(':')
        val last = trimmed.lastIndexOf(':')
        first > 0 && first == last
    }
    if (!hasExplicitPort) return null
    val hp = HostPort.parse(trimmed)
    val ip = com.gammagamma.armada.tailscale.parseNumericIp(hp.host) ?: return null
    HostPort.fromInet(ip, hp.port)
}.getOrNull()

private fun stripPortForIpCheck(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.startsWith('[')) {
        val close = trimmed.indexOf(']')
        if (close > 1) return trimmed.substring(1, close)
    }
    val first = trimmed.indexOf(':')
    val last = trimmed.lastIndexOf(':')
    return if (first > 0 && first == last) trimmed.substring(0, last) else trimmed
}

private fun directTransportHint(kind: AccessMethodKind, addrStr: String): ConnectionTransport =
    when (kind) {
        AccessMethodKind.TAILSCALE -> ConnectionTransport.TAILSCALE
        AccessMethodKind.LAN -> ConnectionTransport.LAN
        AccessMethodKind.CUSTOM -> ConnectionTransport.fromHost(stripPortForIpCheck(addrStr))
        AccessMethodKind.RELAY -> ConnectionTransport.RELAY
    }

fun planConnectionRoutes(
    config: PeerAccessConfig,
    discovered: List<HostPort>,
    known: List<HostPort>,
    tailscaleAddr: HostPort?,
    availableRelayPeers: List<String>,
    tailscaleAvailable: Boolean,
    enableTailscaleGlobal: Boolean,
    overrideRouteId: String? = null,
): List<PlannedRoute> {
    val discLan = discovered.filter { !isTailscaleHost(it.host) }
    val discTs = discovered.filter { isTailscaleHost(it.host) }

    val knownLan = known.filter { !isTailscaleHost(it.host) }.toMutableList()
    val knownTs = known.filter { isTailscaleHost(it.host) }.toMutableList()
    if (tailscaleAddr != null) {
        if (isTailscaleHost(tailscaleAddr.host)) {
            if (!knownTs.contains(tailscaleAddr)) knownTs.add(tailscaleAddr)
        } else {
            if (!knownLan.contains(tailscaleAddr)) knownLan.add(tailscaleAddr)
        }
    }

    val savedLan = mutableListOf<PlannedRoute.Direct>()
    val savedCustomLan = mutableListOf<PlannedRoute.Direct>()
    val savedCustomTs = mutableListOf<PlannedRoute.Direct>()
    val savedTs = mutableListOf<PlannedRoute.Direct>()
    val savedRelay = mutableListOf<PlannedRoute.Relay>()

    for (m in config.accessMethods) {
        if (!m.enabled) continue
        when (m.kind) {
            AccessMethodKind.LAN -> {
                val addr = m.address ?: continue
                savedLan.add(
                    PlannedRoute.Direct(
                        addrStr = addr,
                        resolved = parseLiteralHostPort(addr),
                        methodId = m.id,
                        kind = AccessMethodKind.LAN,
                        transportHint = ConnectionTransport.LAN,
                    ),
                )
            }
            AccessMethodKind.TAILSCALE -> {
                if (!enableTailscaleGlobal) continue
                val addr = m.address ?: continue
                savedTs.add(
                    PlannedRoute.Direct(
                        addrStr = addr,
                        resolved = parseLiteralHostPort(addr),
                        methodId = m.id,
                        kind = AccessMethodKind.TAILSCALE,
                        transportHint = ConnectionTransport.TAILSCALE,
                    ),
                )
            }
            AccessMethodKind.CUSTOM -> {
                val addr = m.address ?: continue
                val hint = directTransportHint(AccessMethodKind.CUSTOM, addr)
                if (hint == ConnectionTransport.TAILSCALE && !enableTailscaleGlobal) continue
                val route = PlannedRoute.Direct(
                    addrStr = addr,
                    resolved = parseLiteralHostPort(addr),
                    methodId = m.id,
                    kind = AccessMethodKind.CUSTOM,
                    transportHint = hint,
                )
                if (hint == ConnectionTransport.TAILSCALE) {
                    savedCustomTs.add(route)
                } else {
                    savedCustomLan.add(route)
                }
            }
            AccessMethodKind.RELAY -> {
                val rid = m.relayDeviceId ?: continue
                savedRelay.add(PlannedRoute.Relay(relayDeviceId = rid, methodId = m.id))
            }
        }
    }

    val autoLan = if (config.allowAutoLan) {
        (discLan + knownLan).map { addr ->
            PlannedRoute.Direct(
                addrStr = addr.toString(),
                resolved = addr,
                methodId = AUTO_LAN_ROUTE_ID,
                kind = AccessMethodKind.LAN,
                transportHint = ConnectionTransport.LAN,
            )
        }
    } else {
        emptyList()
    }

    val autoTsPrimary = if (config.allowAutoTailscale && enableTailscaleGlobal && tailscaleAvailable) {
        (discTs + knownTs).map { addr ->
            PlannedRoute.Direct(
                addrStr = addr.toString(),
                resolved = addr,
                methodId = AUTO_TAILSCALE_ROUTE_ID,
                kind = AccessMethodKind.TAILSCALE,
                transportHint = ConnectionTransport.TAILSCALE,
            )
        }
    } else {
        emptyList()
    }

    val autoRelays = if (config.allowAutoRelay) {
        availableRelayPeers.map { rid ->
            PlannedRoute.Relay(relayDeviceId = rid, methodId = "$RELAY_ROUTE_PREFIX$rid")
        }
    } else {
        emptyList()
    }

    val liveSavedRelays = savedRelay.filter { availableRelayPeers.contains(it.relayDeviceId) }
    val otherSavedRelays = savedRelay.filterNot { availableRelayPeers.contains(it.relayDeviceId) }

    val out = mutableListOf<PlannedRoute>()
    val seenDirect = mutableSetOf<String>()
    val seenRelays = mutableSetOf<String>()

    fun pushUnique(route: PlannedRoute) {
        when (route) {
            is PlannedRoute.Direct -> {
                val key = route.resolved?.toString() ?: route.addrStr.trim().lowercase()
                if (seenDirect.add(key)) out.add(route)
            }
            is PlannedRoute.Relay -> {
                if (seenRelays.add(route.relayDeviceId)) out.add(route)
            }
        }
    }

    val targetPref = overrideRouteId ?: config.preferredAccessMethodId
    if (targetPref != null) {
        when {
            targetPref == AUTO_LAN_ROUTE_ID -> autoLan.forEach(::pushUnique)
            targetPref == AUTO_TAILSCALE_ROUTE_ID -> {
                autoTsPrimary.forEach(::pushUnique)
                savedTs.forEach(::pushUnique)
                savedCustomTs.forEach(::pushUnique)
            }
            targetPref.startsWith(RELAY_ROUTE_PREFIX) -> {
                val rid = targetPref.removePrefix(RELAY_ROUTE_PREFIX)
                if (rid.isNotEmpty()) {
                    pushUnique(PlannedRoute.Relay(relayDeviceId = rid, methodId = targetPref))
                }
            }
            else -> {
                val method = config.accessMethods.firstOrNull { it.id == targetPref }
                if (method != null) {
                    when (method.kind) {
                        AccessMethodKind.LAN, AccessMethodKind.TAILSCALE, AccessMethodKind.CUSTOM -> {
                            val addr = method.address
                            if (addr != null) {
                                val hint = directTransportHint(method.kind, addr)
                                if (hint != ConnectionTransport.TAILSCALE || enableTailscaleGlobal) {
                                    pushUnique(
                                        PlannedRoute.Direct(
                                            addrStr = addr,
                                            resolved = parseLiteralHostPort(addr),
                                            methodId = method.id,
                                            kind = method.kind,
                                            transportHint = hint,
                                        ),
                                    )
                                }
                            }
                        }
                        AccessMethodKind.RELAY -> {
                            method.relayDeviceId?.let { rid ->
                                pushUnique(PlannedRoute.Relay(relayDeviceId = rid, methodId = method.id))
                            }
                        }
                    }
                }
            }
        }
    }

    autoLan.forEach(::pushUnique)
    savedLan.forEach(::pushUnique)
    savedCustomLan.forEach(::pushUnique)
    if (tailscaleAvailable && enableTailscaleGlobal) {
        autoTsPrimary.forEach(::pushUnique)
        savedTs.forEach(::pushUnique)
        savedCustomTs.forEach(::pushUnique)
    }
    liveSavedRelays.forEach(::pushUnique)
    autoRelays.forEach(::pushUnique)
    otherSavedRelays.forEach(::pushUnique)
    if (enableTailscaleGlobal && !tailscaleAvailable) {
        savedTs.forEach(::pushUnique)
        savedCustomTs.forEach(::pushUnique)
    }

    return out
}

fun shouldAutoUpgrade(
    config: PeerAccessConfig,
    currentTransport: ConnectionTransport,
    currentMethodId: String?,
    candidateTransport: ConnectionTransport,
): Boolean {
    if (candidateTransport.priorityRank() >= currentTransport.priorityRank()) return false
    if (candidateTransport == ConnectionTransport.LAN && !config.allowAutoLan) return false
    if (candidateTransport == ConnectionTransport.TAILSCALE && !config.allowAutoTailscale) return false
    val pref = config.preferredAccessMethodId
    if (pref != null && pref != AUTO_LAN_ROUTE_ID) {
        if (currentMethodId == pref) return false
        if (pref == AUTO_TAILSCALE_ROUTE_ID && currentTransport == ConnectionTransport.TAILSCALE) return false
        if (pref.startsWith(RELAY_ROUTE_PREFIX) && currentTransport == ConnectionTransport.RELAY) return false
        val method = config.accessMethods.firstOrNull { it.id == pref && it.enabled }
        if (method != null && method.kind.transport() == currentTransport) return false
    }
    return true
}

fun isActiveConnectionAllowed(
    config: PeerAccessConfig,
    transport: ConnectionTransport,
    directAddr: HostPort?,
    relayDeviceId: String?,
): Boolean = when (transport) {
    ConnectionTransport.LAN -> {
        if (config.allowAutoLan) return true
        if (directAddr == null) return false
        val addrStr = directAddr.toString()
        val hostStr = directAddr.host
        config.accessMethods.any { m ->
            m.enabled &&
                (m.kind == AccessMethodKind.LAN || m.kind == AccessMethodKind.CUSTOM) &&
                m.address != null &&
                (m.address.equals(addrStr, ignoreCase = true) ||
                    (directAddr.port == ProtocolConstants.DEFAULT_TCP_PORT &&
                        m.address.equals(hostStr, ignoreCase = true)))
        }
    }
    ConnectionTransport.TAILSCALE -> {
        if (config.allowAutoTailscale) return true
        if (directAddr == null) return false
        val addrStr = directAddr.toString()
        val hostStr = directAddr.host
        config.accessMethods.any { m ->
            m.enabled &&
                (m.kind == AccessMethodKind.TAILSCALE || m.kind == AccessMethodKind.CUSTOM) &&
                m.address != null &&
                (m.address.equals(addrStr, ignoreCase = true) ||
                    (directAddr.port == ProtocolConstants.DEFAULT_TCP_PORT &&
                        m.address.equals(hostStr, ignoreCase = true)))
        }
    }
    ConnectionTransport.RELAY -> {
        if (config.allowAutoRelay) return true
        if (relayDeviceId == null) return false
        config.accessMethods.any { m ->
            m.enabled && m.kind == AccessMethodKind.RELAY && m.relayDeviceId == relayDeviceId
        }
    }
}

fun inferActiveMethodId(
    config: PeerAccessConfig,
    transport: ConnectionTransport,
    remoteAddr: HostPort?,
    relayDeviceId: String?,
): String = when (transport) {
    ConnectionTransport.RELAY -> {
        if (relayDeviceId != null) {
            val saved = config.accessMethods.firstOrNull {
                it.enabled && it.kind == AccessMethodKind.RELAY && it.relayDeviceId == relayDeviceId
            }
            saved?.id ?: "$RELAY_ROUTE_PREFIX$relayDeviceId"
        } else {
            "relay:unknown"
        }
    }
    ConnectionTransport.LAN, ConnectionTransport.TAILSCALE -> {
        if (remoteAddr != null) {
            val addrStr = remoteAddr.toString()
            val hostStr = remoteAddr.host
            val saved = config.accessMethods.firstOrNull { m ->
                m.enabled &&
                    m.kind != AccessMethodKind.RELAY &&
                    m.address != null &&
                    (m.address.equals(addrStr, ignoreCase = true) ||
                        (remoteAddr.port == ProtocolConstants.DEFAULT_TCP_PORT &&
                            m.address.equals(hostStr, ignoreCase = true)))
            }
            if (saved != null) return saved.id
        }
        if (transport == ConnectionTransport.TAILSCALE) AUTO_TAILSCALE_ROUTE_ID else AUTO_LAN_ROUTE_ID
    }
}
