package com.gammagamma.armada.platform

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.util.Log
import com.gammagamma.armada.discovery.DiscoveredDevice
import com.gammagamma.armada.discovery.DiscoveryEvent
import com.gammagamma.armada.discovery.DiscoverySource
import com.gammagamma.armada.discovery.MdnsDiscoveryProvider
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.ProtocolConstants
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine

class NsdMdnsProvider(private val context: Context) : MdnsDiscoveryProvider {
    private val tag = "ArmadaNsd"
    private val nsdManager = context.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val wifiManager = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
    private var multicastLock: WifiManager.MulticastLock? = null

    private var scope: CoroutineScope? = null
    private var localDeviceId: String = ""
    private var onEventCallback: ((DiscoveryEvent) -> Unit)? = null

    private var regListener: NsdManager.RegistrationListener? = null
    private var discListener: NsdManager.DiscoveryListener? = null
    private val knownServiceIds = ConcurrentHashMap<String, String>()
    private val activeCallbacks = ConcurrentHashMap<String, Any>()
    private val resolveQueue = Channel<NsdServiceInfo>(Channel.UNLIMITED)
    private val executor = Executors.newSingleThreadExecutor()

    override fun start(
        deviceId: String,
        deviceName: String,
        deviceType: DeviceType,
        tcpPort: Int,
        fpPrefix: String,
        onEvent: (DiscoveryEvent) -> Unit,
    ) {
        stop()
        localDeviceId = deviceId
        onEventCallback = onEvent
        scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        runCatching {
            multicastLock = wifiManager?.createMulticastLock("armada_mdns")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }

        registerService(deviceId, deviceName, deviceType, tcpPort, fpPrefix)
        startDiscovery()

        if (Build.VERSION.SDK_INT < 34) {
            scope?.launch {
                for (info in resolveQueue) {
                    resolveLegacy(info)
                }
            }
        }
    }

    override fun refresh() {
        val cb = onEventCallback ?: return
        if (localDeviceId.isBlank()) return
        stopDiscoveryOnly()
        startDiscovery()
        Log.d(tag, "restarted NSD service discovery")
        // keep callback referenced
        onEventCallback = cb
    }

    override fun stop() {
        stopDiscoveryOnly()
        regListener?.let { listener ->
            runCatching { nsdManager.unregisterService(listener) }
        }
        regListener = null
        runCatching {
            if (multicastLock?.isHeld == true) {
                multicastLock?.release()
            }
        }
        multicastLock = null
        scope?.cancel()
        scope = null
    }

    private fun stopDiscoveryOnly() {
        discListener?.let { listener ->
            runCatching { nsdManager.stopServiceDiscovery(listener) }
        }
        discListener = null
        knownServiceIds.clear()
        if (Build.VERSION.SDK_INT >= 34) {
            activeCallbacks.values.forEach { cb ->
                @Suppress("NewApi")
                runCatching { nsdManager.unregisterServiceInfoCallback(cb as NsdManager.ServiceInfoCallback) }
            }
            activeCallbacks.clear()
        }
    }

    private fun registerService(
        deviceId: String,
        deviceName: String,
        deviceType: DeviceType,
        tcpPort: Int,
        fpPrefix: String,
    ) {
        val info = NsdServiceInfo().apply {
            serviceName = "armada-${deviceId.take(8)}"
            serviceType = ProtocolConstants.MDNS_SERVICE_TYPE
            port = tcpPort
            setAttribute("v", ProtocolConstants.PROTOCOL_VERSION.toString())
            setAttribute("id", deviceId)
            setAttribute("name", deviceName)
            setAttribute("type", if (deviceType == DeviceType.ANDROID) "android" else "linux")
            setAttribute("fp", fpPrefix)
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(nsdServiceInfo: NsdServiceInfo) {
                Log.i(tag, "NSD registered ${nsdServiceInfo.serviceName} on port $tcpPort")
            }

            override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                Log.w(tag, "NSD registration failed: $errorCode")
            }

            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {
                Log.d(tag, "NSD unregistered ${serviceInfo.serviceName}")
            }

            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                Log.w(tag, "NSD unregistration failed: $errorCode")
            }
        }
        regListener = listener
        runCatching {
            nsdManager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
        }.onFailure { e ->
            Log.w(tag, "registerService error: ${e.message}")
        }
    }

    private fun startDiscovery() {
        val listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {
                Log.d(tag, "NSD discovery started for $regType")
            }

            override fun onServiceFound(service: NsdServiceInfo) {
                if (service.serviceName == "armada-${localDeviceId.take(8)}") return
                if (Build.VERSION.SDK_INT >= 34) {
                    subscribeServiceInfoApi34(service)
                } else {
                    resolveQueue.trySend(service)
                }
            }

            override fun onServiceLost(service: NsdServiceInfo) {
                val id = knownServiceIds.remove(service.serviceName)
                if (Build.VERSION.SDK_INT >= 34) {
                    (activeCallbacks.remove(service.serviceName) as? NsdManager.ServiceInfoCallback)?.let { cb ->
                        runCatching { nsdManager.unregisterServiceInfoCallback(cb) }
                    }
                }
                if (id != null) {
                    onEventCallback?.invoke(DiscoveryEvent.Lost(id, DiscoverySource.MDNS))
                }
            }

            override fun onDiscoveryStopped(serviceType: String) {
                Log.d(tag, "NSD discovery stopped")
            }

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                Log.w(tag, "NSD start discovery failed: $errorCode")
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                Log.w(tag, "NSD stop discovery failed: $errorCode")
            }
        }
        discListener = listener
        runCatching {
            nsdManager.discoverServices(ProtocolConstants.MDNS_SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
        }.onFailure { e ->
            Log.w(tag, "discoverServices error: ${e.message}")
        }
    }

    private fun subscribeServiceInfoApi34(service: NsdServiceInfo) {
        if (Build.VERSION.SDK_INT < 34) return
        val name = service.serviceName
        if (activeCallbacks.containsKey(name)) return
        val cb = object : NsdManager.ServiceInfoCallback {
            override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) {
                activeCallbacks.remove(name)
            }

            override fun onServiceUpdated(serviceInfo: NsdServiceInfo) {
                handleResolved(serviceInfo, serviceInfo.hostAddresses)
            }

            override fun onServiceLost() {
                val id = knownServiceIds.remove(name)
                if (id != null) {
                    onEventCallback?.invoke(DiscoveryEvent.Lost(id, DiscoverySource.MDNS))
                }
            }

            override fun onServiceInfoCallbackUnregistered() {
                activeCallbacks.remove(name)
            }
        }
        activeCallbacks[name] = cb
        runCatching {
            nsdManager.registerServiceInfoCallback(service, executor, cb)
        }.onFailure {
            activeCallbacks.remove(name)
        }
    }

    @Suppress("DEPRECATION")
    private suspend fun resolveLegacy(service: NsdServiceInfo) {
        suspendCancellableCoroutine<Unit> { cont ->
            val listener = object : NsdManager.ResolveListener {
                override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                    if (cont.isActive) cont.resume(Unit)
                }

                override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                    val hosts = listOfNotNull(serviceInfo.host)
                    handleResolved(serviceInfo, hosts)
                    if (cont.isActive) cont.resume(Unit)
                }
            }
            runCatching {
                nsdManager.resolveService(service, listener)
            }.onFailure {
                if (cont.isActive) cont.resume(Unit)
            }
        }
    }

    private fun handleResolved(info: NsdServiceInfo, hosts: List<InetAddress>) {
        val attrs = info.attributes ?: emptyMap()
        val id = attrs["id"]?.toString(Charsets.UTF_8) ?: return
        if (id == localDeviceId) return

        val picked = pickBestAddress(hosts) ?: return
        val port = info.port
        if (port !in 1..65535) return

        val name = attrs["name"]?.toString(Charsets.UTF_8) ?: info.serviceName
        val typeStr = attrs["type"]?.toString(Charsets.UTF_8)
        val deviceType = if (typeStr == "android") DeviceType.ANDROID else DeviceType.LINUX
        val fpPrefix = attrs["fp"]?.toString(Charsets.UTF_8).orEmpty()

        knownServiceIds[info.serviceName] = id
        onEventCallback?.invoke(
            DiscoveryEvent.Found(
                DiscoveredDevice(
                    deviceId = id,
                    deviceName = name,
                    deviceType = deviceType,
                    addr = HostPort.fromInet(picked, port),
                    fpPrefix = fpPrefix,
                    source = DiscoverySource.MDNS,
                ),
            ),
        )
    }

    private fun pickBestAddress(hosts: List<InetAddress>): InetAddress? {
        val v4 = hosts.firstOrNull { it is Inet4Address && !it.isLoopbackAddress }
        if (v4 != null) return v4
        return hosts.firstOrNull {
            !it.isLoopbackAddress && !(it is Inet6Address && it.isLinkLocalAddress)
        }
    }
}
