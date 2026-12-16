package com.gammagamma.armada.platform

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class AndroidNetworkMonitor(
    context: Context,
    private val onNetworkChanged: suspend () -> Unit,
) {
    private val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var debounceJob: Job? = null
    private var initialBurstIgnored = false

    private fun buildCallback() = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            scheduleNotify()
        }

        override fun onLost(network: Network) {
            scheduleNotify()
        }

        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            scheduleNotify()
        }
    }

    private val callback = buildCallback()
    private val vpnCallback = buildCallback()

    fun start() {
        val req = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .build()
        runCatching { cm.registerNetworkCallback(req, callback) }
        val vpnReq = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_VPN)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        runCatching { cm.registerNetworkCallback(vpnReq, vpnCallback) }
        scope.launch {
            delay(1000L)
            initialBurstIgnored = true
        }
    }

    private fun scheduleNotify() {
        if (!initialBurstIgnored) return
        debounceJob?.cancel()
        debounceJob = scope.launch {
            delay(500L)
            onNetworkChanged()
        }
    }

    fun stop() {
        runCatching { cm.unregisterNetworkCallback(callback) }
        runCatching { cm.unregisterNetworkCallback(vpnCallback) }
        debounceJob?.cancel()
        scope.cancel()
    }
}
