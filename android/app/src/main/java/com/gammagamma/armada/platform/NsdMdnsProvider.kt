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
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.protocol.defaultCapabilitiesFor
import com.gammagamma.armada.protocol.encodeMdnsCaps
import com.gammagamma.armada.protocol.normalizeCapabilities
import com.gammagamma.armada.protocol.parseMdnsCaps
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine

class NsdMdnsProvider(private val context: Context) : MdnsDiscoveryProvider {
    private val tag = "ArmadaNsd"
    private val nsdManager = context.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val wifiManager = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
    private var multicastLock: WifiManager.MulticastLock? = null

    private var scope: CoroutineScope? = null
    private var localDeviceId: String = ""
    private var localDeviceName: String = ""
    private var localDeviceType: DeviceType = DeviceType.ANDROID
    private var localTcpPort: Int = 0
    private var localFpPrefix: String = ""
    private var localCapabilities: List<String> = emptyList()
    private var localFormFactor: FormFactor? = null
    private var onEventCallback: ((DiscoveryEvent) -> Unit)? = null

    private val regLock = Any()
    private val regGeneration = AtomicLong(0L)
    private var regListener: NsdManager.RegistrationListener? = null
    private var regUnregisterDone: CompletableDeferred<Unit>? = null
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
        start(
            deviceId = deviceId,
            deviceName = deviceName,
            deviceType = deviceType,
            tcpPort = tcpPort,
            fpPrefix = fpPrefix,
            capabilities = defaultCapabilitiesFor(deviceType),
            formFactor = null,
            onEvent = onEvent,
        )
    }

    override fun start(
        deviceId: String,
        deviceName: String,
        deviceType: DeviceType,
        tcpPort: Int,
        fpPrefix: String,
        capabilities: List<String>,
        formFactor: FormFactor?,
        onEvent: (DiscoveryEvent) -> Unit,
    ) {
        stop()
        val gen = synchronized(regLock) {
            localDeviceId = deviceId
            localDeviceName = deviceName
            localDeviceType = deviceType
            localTcpPort = tcpPort
            localFpPrefix = fpPrefix
            localCapabilities = normalizeCapabilities(capabilities)
            localFormFactor = formFactor?.normalizedOrNull()
            onEventCallback = onEvent
            scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
            regGeneration.incrementAndGet()
        }

        runCatching {
            multicastLock = wifiManager?.createMulticastLock("armada_mdns")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }

        registerService(
            gen = gen,
            deviceId = deviceId,
            deviceName = deviceName,
            deviceType = deviceType,
            tcpPort = tcpPort,
            fpPrefix = fpPrefix,
            capabilities = localCapabilities,
            formFactor = localFormFactor,
        )
        startDiscovery()

        if (Build.VERSION.SDK_INT < 34) {
            scope?.launch {
                for (info in resolveQueue) {
                    resolveLegacy(info)
                }
            }
        }
    }

    override fun updateAdvertisement(
        deviceName: String,
        capabilities: List<String>,
        formFactor: FormFactor?,
    ) {
        val activeScope: CoroutineScope?
        val oldListener: NsdManager.RegistrationListener?
        val oldDone: CompletableDeferred<Unit>?
        val gen: Long
        val devId: String
        val devType: DeviceType
        val tcpPort: Int
        val fpPrefix: String
        val normCaps = normalizeCapabilities(capabilities)
        val normForm = formFactor?.normalizedOrNull()

        synchronized(regLock) {
            localDeviceName = deviceName
            localCapabilities = normCaps
            localFormFactor = normForm
            activeScope = scope
            if (activeScope == null || localDeviceId.isBlank() || localTcpPort !in 1..65535) {
                return
            }
            gen = regGeneration.incrementAndGet()
            devId = localDeviceId
            devType = localDeviceType
            tcpPort = localTcpPort
            fpPrefix = localFpPrefix
            oldListener = regListener
            oldDone = regUnregisterDone
            regListener = null
            regUnregisterDone = null
        }

        if (oldListener != null) {
            val dispatched = runCatching { nsdManager.unregisterService(oldListener) }.isSuccess
            if (!dispatched) {
                oldDone?.complete(Unit)
            }
        }

        activeScope?.launch(Dispatchers.IO) {
            if (oldDone != null) {
                withTimeoutOrNull(1500L) { oldDone.await() }
            }
            val latest = synchronized(regLock) {
                if (regGeneration.get() == gen && scope != null) {
                    Triple(localDeviceName, localCapabilities, localFormFactor)
                } else {
                    null
                }
            } ?: return@launch

            registerService(
                gen = gen,
                deviceId = devId,
                deviceName = latest.first,
                deviceType = devType,
                tcpPort = tcpPort,
                fpPrefix = fpPrefix,
                capabilities = latest.second,
                formFactor = latest.third,
            )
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
        val oldListener: NsdManager.RegistrationListener?
        synchronized(regLock) {
            regGeneration.incrementAndGet()
            oldListener = regListener
            regListener = null
            regUnregisterDone?.complete(Unit)
            regUnregisterDone = null
            scope?.cancel()
            scope = null
        }
        oldListener?.let { listener ->
            runCatching { nsdManager.unregisterService(listener) }
        }
        runCatching {
            if (multicastLock?.isHeld == true) {
                multicastLock?.release()
            }
        }
        multicastLock = null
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
        gen: Long,
        deviceId: String,
        deviceName: String,
        deviceType: DeviceType,
        tcpPort: Int,
        fpPrefix: String,
        capabilities: List<String>,
        formFactor: FormFactor?,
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
            setAttribute("caps", encodeMdnsCaps(capabilities))
            formFactor?.normalizedOrNull()?.wireName?.let { formWire ->
                setAttribute("form", formWire)
            }
        }
        val unregisterDone = CompletableDeferred<Unit>()
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(nsdServiceInfo: NsdServiceInfo) {
                Log.i(tag, "NSD registered ${nsdServiceInfo.serviceName} on port $tcpPort")
                if (regGeneration.get() != gen) {
                    runCatching { nsdManager.unregisterService(this) }
                }
            }

            override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                Log.w(tag, "NSD registration failed: $errorCode")
                unregisterDone.complete(Unit)
            }

            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {
                Log.d(tag, "NSD unregistered ${serviceInfo.serviceName}")
                unregisterDone.complete(Unit)
            }

            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                Log.w(tag, "NSD unregistration failed: $errorCode")
                unregisterDone.complete(Unit)
            }
        }
        val proceed = synchronized(regLock) {
            if (regGeneration.get() == gen && scope != null) {
                regListener = listener
                regUnregisterDone = unregisterDone
                true
            } else {
                false
            }
        }
        if (!proceed) return
        runCatching {
            nsdManager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
        }.onFailure { e ->
            Log.w(tag, "registerService error: ${e.message}")
            unregisterDone.complete(Unit)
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
        val capabilities = if (attrs.containsKey("caps")) {
            val rawCaps = attrs["caps"]?.toString(Charsets.UTF_8).orEmpty()
            parseMdnsCaps(rawCaps)
        } else {
            null
        }
        val formFactor = attrs["form"]?.toString(Charsets.UTF_8)?.let { FormFactor.fromWire(it) }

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
                    capabilities = capabilities,
                    formFactor = formFactor,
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
