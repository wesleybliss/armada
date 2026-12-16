package com.gammagamma.armada.platform

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import com.gammagamma.armada.tailscale.TailscaleProvider
import com.gammagamma.armada.tailscale.TailscaleSnapshot
import com.gammagamma.armada.tailscale.detectLocalTailscaleInterface
import com.gammagamma.armada.tailscale.parseTailscaleLinkProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.net.Inet4Address
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

class AndroidTailscaleProvider(
    context: Context,
) : TailscaleProvider {
    private val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    private val vpnLinks = ConcurrentHashMap<Network, LinkProperties>()
    private val registered = AtomicBoolean(false)

    @Volatile
    private var onChangeCallback: (() -> Unit)? = null

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            runCatching { cm.getLinkProperties(network) }.getOrNull()?.let { lp ->
                vpnLinks[network] = lp
            }
            onChangeCallback?.invoke()
        }

        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            vpnLinks[network] = linkProperties
            onChangeCallback?.invoke()
        }

        override fun onLost(network: Network) {
            vpnLinks.remove(network)
            onChangeCallback?.invoke()
        }
    }

    override fun start(onChange: () -> Unit) {
        onChangeCallback = onChange
        if (!registered.compareAndSet(false, true)) return
        val req = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_VPN)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        runCatching { cm.registerNetworkCallback(req, callback) }
            .onFailure { registered.set(false) }
    }

    override fun stop() {
        onChangeCallback = null
        if (registered.compareAndSet(true, false)) {
            runCatching { cm.unregisterNetworkCallback(callback) }
        }
        vpnLinks.clear()
    }

    override suspend fun query(): TailscaleSnapshot = withContext(Dispatchers.IO) {
        val candidates = linkedMapOf<Network, LinkProperties>()
        for ((net, lp) in vpnLinks) {
            candidates[net] = lp
        }
        @Suppress("DEPRECATION")
        val allNetworks = runCatching { cm.allNetworks }.getOrNull().orEmpty()
        for (net in allNetworks) {
            if (candidates.containsKey(net)) continue
            val caps = runCatching { cm.getNetworkCapabilities(net) }.getOrNull() ?: continue
            if (!caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
            val lp = runCatching { cm.getLinkProperties(net) }.getOrNull() ?: continue
            candidates[net] = lp
        }

        for (lp in candidates.values) {
            val linkAddrs = lp.linkAddresses.mapNotNull { it.address }
            val dnsServers = lp.dnsServers
            val domains = lp.domains
            val hostRoutes = lp.routes.mapNotNull { route ->
                val dest = route.destination
                if (dest.prefixLength == 32 && dest.address is Inet4Address) {
                    dest.address
                } else {
                    null
                }
            }
            val snap = parseTailscaleLinkProperties(
                linkAddresses = linkAddrs,
                dnsAddresses = dnsServers,
                domains = domains,
                ipv4HostRoutes = hostRoutes,
            )
            if (snap.available) {
                return@withContext snap
            }
        }

        detectLocalTailscaleInterface()
    }
}
