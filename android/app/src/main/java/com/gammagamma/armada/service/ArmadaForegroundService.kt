package com.gammagamma.armada.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.database.ContentObserver
import android.net.Uri
import android.os.Binder
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.gammagamma.armada.MainActivity
import com.gammagamma.armada.R
import com.gammagamma.armada.data.AndroidSettings
import com.gammagamma.armada.data.ArmadaMessageDatabase
import com.gammagamma.armada.data.DataStoreIdentityStore
import com.gammagamma.armada.data.DataStorePairedDeviceStore
import com.gammagamma.armada.data.DownloadLocation
import com.gammagamma.armada.data.RoomMessageStore
import com.gammagamma.armada.data.SettingsRepository
import com.gammagamma.armada.data.defaultAndroidDeviceName
import com.gammagamma.armada.data.hasPersistedWritePermission
import com.gammagamma.armada.data.resolveSafMimeType
import com.gammagamma.armada.data.resolveTreeDisplayLabel
import com.gammagamma.armada.manager.ArmadaConfig
import com.gammagamma.armada.manager.ArmadaEvent
import com.gammagamma.armada.manager.ArmadaManager
import com.gammagamma.armada.platform.AndroidBatteryProvider
import com.gammagamma.armada.platform.AndroidNetworkMonitor
import com.gammagamma.armada.platform.AndroidTailscaleProvider
import com.gammagamma.armada.platform.NsdMdnsProvider
import com.gammagamma.armada.platform.computeAndroidCapabilities
import com.gammagamma.armada.platform.detectFormFactor
import com.gammagamma.armada.platform.detectHasTelephonySms
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.SmsConversationsResponsePayload
import com.gammagamma.armada.protocol.SmsMessagesResponsePayload
import com.gammagamma.armada.protocol.validateAndNormalizeShareUrl
import com.gammagamma.armada.sms.ArmadaNotificationListenerService
import com.gammagamma.armada.sms.SmsAvatarHelper
import com.gammagamma.armada.sms.SmsBridgeEvent
import com.gammagamma.armada.sms.SmsContentRepository
import com.gammagamma.armada.sms.SmsNotificationBridge
import com.gammagamma.armada.sms.SmsReplyDispatcher
import com.gammagamma.armada.store.EPHEMERAL_MAX_MESSAGES
import com.gammagamma.armada.store.InMemoryMessageStore
import com.gammagamma.armada.store.MessageStorageMode
import com.gammagamma.armada.store.PeerAccessConfig
import com.gammagamma.armada.transfer.FileInputSource
import com.gammagamma.armada.transfer.FileOutputSink
import com.gammagamma.armada.transfer.OutputFileSession
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import java.io.BufferedOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

class ArmadaForegroundService : Service(), ArmadaController {
    private val tag = "ArmadaService"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val binder = LocalBinder()

    private lateinit var manager: ArmadaManager
    private lateinit var batteryProvider: AndroidBatteryProvider
    private lateinit var networkMonitor: AndroidNetworkMonitor
    private lateinit var nm: NotificationManager
    private lateinit var settingsRepo: SettingsRepository
    private lateinit var smsRepo: SmsContentRepository
    private lateinit var smsDispatcher: SmsReplyDispatcher
    private var smsObserver: ContentObserver? = null
    private var smsObserverDebounceJob: Job? = null
    @Volatile
    private var activeSmsWatchedThread: Pair<String, String>? = null
    private var messageDb: ArmadaMessageDatabase? = null

    private val _uiState = MutableStateFlow(ArmadaUiState())
    override val uiState: StateFlow<ArmadaUiState> = _uiState.asStateFlow()

    @Volatile
    private var managerStarted = false

    @Volatile
    private var uiVisible = false

    @Volatile
    private var latestSettings = AndroidSettings()

    @Volatile
    private var hasTelephonySms: Boolean = true

    @Synchronized
    private fun getOrCreateDb(): ArmadaMessageDatabase =
        messageDb ?: ArmadaMessageDatabase.open(applicationContext).also { messageDb = it }

    inner class LocalBinder : Binder() {
        fun controller(): ArmadaController = this@ArmadaForegroundService
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onCreate() {
        super.onCreate()
        nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        createNotificationChannels()
        promoteForeground("Armada ready on local network")

        val identityStore = DataStoreIdentityStore(applicationContext)
        val pairedStore = DataStorePairedDeviceStore(applicationContext)
        batteryProvider = AndroidBatteryProvider(applicationContext)
        val nsdProvider = NsdMdnsProvider(applicationContext)
        val tailscaleProvider = AndroidTailscaleProvider(applicationContext)
        val outputSink = AndroidDownloadsOutputSink(applicationContext) { latestSettings.downloadLocation }

        val detectedTelephonySms = detectHasTelephonySms(applicationContext)
        hasTelephonySms = detectedTelephonySms
        val localFormFactor = detectFormFactor(applicationContext)
        val deviceName = defaultAndroidDeviceName()
        settingsRepo = SettingsRepository(
            context = applicationContext,
            defaultName = deviceName,
            defaultMirrorSms = detectedTelephonySms,
        )
        latestSettings = AndroidSettings(
            deviceName = deviceName,
            mirrorSmsNotifications = detectedTelephonySms,
        )
        _uiState.value = _uiState.value.copy(
            settings = latestSettings,
            hasTelephonySms = detectedTelephonySms,
        )
        smsRepo = SmsContentRepository(applicationContext, SmsAvatarHelper(applicationContext))
        smsDispatcher = SmsReplyDispatcher(applicationContext, smsRepo)
        manager = ArmadaManager(
            config = ArmadaConfig(
                deviceName = deviceName,
                deviceType = DeviceType.ANDROID,
                capabilities = computeAndroidCapabilities(detectedTelephonySms),
                formFactor = localFormFactor,
            ),
            identityStore = identityStore,
            pairedStore = pairedStore,
            outputSink = outputSink,
            mdnsProvider = nsdProvider,
            batteryProvider = batteryProvider,
            tailscaleProvider = tailscaleProvider,
        )

        networkMonitor = AndroidNetworkMonitor(applicationContext) {
            if (managerStarted) {
                manager.onNetworkChanged()
            }
        }

        scope.launch {
            runCatching {
                val initial = settingsRepo.current()
                latestSettings = initial
                if (initial.deviceName != deviceName) {
                    manager.setDeviceName(initial.deviceName)
                }
                if (initial.messageStorage == MessageStorageMode.DATABASE) {
                    manager.setMessageStore(RoomMessageStore(getOrCreateDb().messageDao()))
                }
                manager.setCapabilities(computeAndroidCapabilities(initial.mirrorSmsNotifications))
                manager.setTailscaleEnabled(initial.enableTailscale)
                manager.setAllowPeerRelay(initial.allowPeerRelay)
                manager.start()
                managerStarted = true
                networkMonitor.start()
            }.onFailure { err ->
                Log.e(tag, "failed to start ArmadaManager", err)
                _uiState.value = _uiState.value.copy(
                    serviceRunning = false,
                    lastError = err.message ?: "Failed to start Armada service",
                )
            }
        }

        scope.launch {
            combine(manager.snapshot, batteryProvider.state, settingsRepo.settingsFlow) { snap, bat, settings ->
                latestSettings = settings
                val prevErr = _uiState.value.lastError
                ArmadaUiState(
                    serviceRunning = managerStarted,
                    localInfo = snap.localInfo,
                    localBattery = bat,
                    peers = snap.peers,
                    pendingPairRequests = snap.pendingPairRequests,
                    transfers = snap.transfers,
                    messages = snap.messages,
                    settings = settings,
                    hasTelephonySms = hasTelephonySms,
                    lastError = prevErr,
                )
            }.collect { updated ->
                _uiState.value = updated
                updateOngoingNotification(updated)
            }
        }

        scope.launch {
            manager.events.collect { evt ->
                handleManagerEvent(evt)
            }
        }

        scope.launch {
            SmsNotificationBridge.events.collect { evt ->
                if (!managerStarted || !latestSettings.mirrorSmsNotifications) return@collect
                when (evt) {
                    is SmsBridgeEvent.Posted -> manager.broadcastSmsNotification(evt.payload)
                    is SmsBridgeEvent.Dismissed -> manager.broadcastSmsNotificationDismissed(evt.payload)
                }
            }
        }

        registerSmsContentObserverIfPermitted()
    }

    private fun registerSmsContentObserverIfPermitted() {
        if (smsObserver != null || !smsRepo.hasReadSms()) return
        val observer = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) {
                if (!managerStarted || !latestSettings.mirrorSmsNotifications) return
                smsObserverDebounceJob?.cancel()
                smsObserverDebounceJob = scope.launch {
                    delay(450L)
                    val watched = activeSmsWatchedThread ?: return@launch
                    val (peerId, threadKey) = watched
                    if (peerId !in manager.authenticatedPeerIds()) return@launch
                    runCatching {
                        val (msgs, hasMore) = smsRepo.loadThreadMessages(threadKey, limit = 50, beforeTsMs = null)
                        manager.sendSmsMessagesResponse(
                            peerId,
                            SmsMessagesResponsePayload(
                                requestId = "observer-${System.currentTimeMillis()}",
                                threadKey = threadKey,
                                messages = msgs,
                                hasMore = hasMore,
                            ),
                        )
                    }
                }
            }
        }
        runCatching {
            contentResolver.registerContentObserver(Uri.parse("content://mms-sms/"), true, observer)
            smsObserver = observer
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_APPROVE_PAIR -> {
                val id = intent.getStringExtra(EXTRA_DEVICE_ID)
                if (!id.isNullOrBlank()) {
                    nm.cancel(pairingNotifId(id))
                    approvePair(id)
                }
            }
            ACTION_REJECT_PAIR -> {
                val id = intent.getStringExtra(EXTRA_DEVICE_ID)
                if (!id.isNullOrBlank()) {
                    nm.cancel(pairingNotifId(id))
                    rejectPair(id)
                }
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        smsObserver?.let { obs -> runCatching { contentResolver.unregisterContentObserver(obs) } }
        smsObserver = null
        networkMonitor.stop()
        scope.launch {
            if (managerStarted) {
                runCatching { manager.shutdown() }
            }
            runCatching { messageDb?.close() }
            scope.cancel()
        }
        super.onDestroy()
    }

    override fun triggerDiscovery() {
        if (!managerStarted) return
        manager.triggerDiscovery()
    }

    override fun connectByAddress(address: String) {
        scope.launch {
            runCatching {
                manager.connectByAddressString(address)
            }.onFailure { setError(it.message ?: "Connection failed") }
        }
    }

    override fun requestPair(deviceId: String) {
        scope.launch {
            runCatching {
                manager.requestPair(deviceId)
            }.onFailure { setError(it.message ?: "Pairing failed") }
        }
    }

    override fun requestPairByAddress(address: String) {
        scope.launch {
            runCatching {
                manager.requestPairByAddressString(address)
            }.onFailure { setError(it.message ?: "Pairing failed") }
        }
    }

    override fun approvePair(deviceId: String) {
        scope.launch {
            nm.cancel(pairingNotifId(deviceId))
            runCatching {
                manager.approvePair(deviceId)
            }.onFailure { setError(it.message ?: "Approve pair failed") }
        }
    }

    override fun rejectPair(deviceId: String) {
        scope.launch {
            nm.cancel(pairingNotifId(deviceId))
            runCatching {
                manager.rejectPair(deviceId, "rejected_by_user")
            }.onFailure { setError(it.message ?: "Reject pair failed") }
        }
    }

    override fun unpairDevice(deviceId: String) {
        scope.launch {
            runCatching {
                manager.unpairDevice(deviceId)
            }.onFailure { setError(it.message ?: "Unpair failed") }
        }
    }

    override fun sendFiles(deviceId: String, uris: List<Uri>) {
        if (uris.isEmpty()) return
        scope.launch {
            runCatching {
                val sources = uris.map { ContentUriInputSource(applicationContext.contentResolver, it) }
                manager.sendFiles(deviceId, sources)
            }.onFailure { setError(it.message ?: "Send files failed") }
        }
    }

    override fun sendMessage(deviceId: String, text: String) {
        scope.launch {
            runCatching {
                manager.sendMessage(deviceId, text)
            }.onFailure { setError(it.message ?: "Send message failed") }
        }
    }

    override fun shareUrl(deviceId: String, url: String, title: String?) {
        scope.launch {
            runCatching {
                manager.shareUrl(deviceId, url, title)
            }.onFailure {
                Log.w(tag, "shareUrl failed", it)
                setError(it.message ?: "Share link failed")
            }
        }
    }

    override fun cancelTransfer(transferId: String) {
        scope.launch {
            runCatching {
                manager.cancelTransfer(transferId)
            }.onFailure { setError(it.message ?: "Cancel transfer failed") }
        }
    }

    override fun updateDeviceName(name: String) {
        val trimmed = name.trim()
        if (trimmed.isEmpty()) {
            setError("Device name cannot be empty")
            return
        }
        scope.launch {
            runCatching {
                manager.setDeviceName(trimmed)
                settingsRepo.update { it.copy(deviceName = trimmed) }
            }.onFailure { setError(it.message ?: "Failed to update device name") }
        }
    }

    override fun setMessageStorageMode(mode: MessageStorageMode) {
        scope.launch {
            runCatching {
                val curMode = latestSettings.messageStorage
                if (curMode != mode) {
                    val newStore = when (mode) {
                        MessageStorageMode.DATABASE -> RoomMessageStore(getOrCreateDb().messageDao())
                        MessageStorageMode.EPHEMERAL -> {
                            val carry = manager.listMessages().takeLast(EPHEMERAL_MAX_MESSAGES)
                            InMemoryMessageStore(EPHEMERAL_MAX_MESSAGES, initial = carry)
                        }
                    }
                    manager.setMessageStore(newStore)
                }
                settingsRepo.update { it.copy(messageStorage = mode) }
            }.onFailure { setError(it.message ?: "Failed to update message storage") }
        }
    }

    override fun setNotifyMessages(enabled: Boolean) {
        scope.launch {
            runCatching {
                settingsRepo.update { it.copy(notifyMessages = enabled) }
            }.onFailure { setError(it.message ?: "Failed to update settings") }
        }
    }

    override fun setShowMessagePreview(enabled: Boolean) {
        scope.launch {
            runCatching {
                settingsRepo.update { it.copy(showMessagePreview = enabled) }
            }.onFailure { setError(it.message ?: "Failed to update settings") }
        }
    }

    override fun setNotifyTransfers(enabled: Boolean) {
        scope.launch {
            runCatching {
                settingsRepo.update { it.copy(notifyTransfers = enabled) }
            }.onFailure { setError(it.message ?: "Failed to update settings") }
        }
    }

    override fun setMirrorSmsNotifications(enabled: Boolean) {
        scope.launch {
            runCatching {
                val updated = settingsRepo.setMirrorSmsNotifications(enabled)
                latestSettings = updated
                if (managerStarted) {
                    manager.setCapabilities(computeAndroidCapabilities(enabled))
                }
            }.onFailure { setError(it.message ?: "Failed to update settings") }
        }
    }

    override fun setEnableTailscale(enabled: Boolean) {
        scope.launch {
            runCatching {
                settingsRepo.update { it.copy(enableTailscale = enabled) }
                manager.setTailscaleEnabled(enabled)
            }.onFailure { setError(it.message ?: "Failed to update Tailscale setting") }
        }
    }

    override fun setAllowPeerRelay(enabled: Boolean) {
        scope.launch {
            runCatching {
                settingsRepo.update { it.copy(allowPeerRelay = enabled) }
                manager.setAllowPeerRelay(enabled)
            }.onFailure { setError(it.message ?: "Failed to update peer relay setting") }
        }
    }

    override fun updatePeerAccessConfig(deviceId: String, config: PeerAccessConfig) {
        scope.launch {
            runCatching {
                manager.updatePeerAccessConfig(deviceId, config)
            }.onFailure { setError(it.message ?: "Failed to update access methods") }
        }
    }

    override fun connectPeerViaRoute(deviceId: String, routeId: String?) {
        scope.launch {
            runCatching {
                manager.connectPeerViaRoute(deviceId, routeId)
            }.onFailure { setError(it.message ?: "Connection failed") }
        }
    }

    override fun setDownloadLocation(location: DownloadLocation) {
        scope.launch {
            runCatching {
                applyDownloadLocationUpdate(location)
            }.onFailure { setError(it.message ?: "Failed to update download location") }
        }
    }

    override fun setCustomDownloadTree(treeUri: Uri) {
        scope.launch {
            runCatching {
                if (!DocumentsContract.isTreeUri(treeUri) ||
                    runCatching { DocumentsContract.getTreeDocumentId(treeUri) }.isFailure
                ) {
                    setError("Selected location is not a valid folder")
                    return@launch
                }
                val label = resolveTreeDisplayLabel(applicationContext, treeUri)
                applyDownloadLocationUpdate(
                    DownloadLocation.CustomTree(
                        treeUriString = treeUri.toString(),
                        displayLabel = label,
                    ),
                )
            }.onFailure { setError(it.message ?: "Failed to set custom download folder") }
        }
    }

    private suspend fun applyDownloadLocationUpdate(location: DownloadLocation) {
        var prev: DownloadLocation = latestSettings.downloadLocation
        val updated = settingsRepo.update { cur ->
            prev = cur.downloadLocation
            cur.copy(downloadLocation = location)
        }
        latestSettings = updated
        val previous = prev
        if (previous is DownloadLocation.CustomTree &&
            (location !is DownloadLocation.CustomTree || location.treeUriString != previous.treeUriString)
        ) {
            val oldUri = Uri.parse(previous.treeUriString)
            runCatching {
                contentResolver.releasePersistableUriPermission(
                    oldUri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
            }
        }
    }

    override fun reportError(message: String) {
        setError(message)
    }

    override fun clearMessages() {
        scope.launch {
            runCatching {
                manager.clearMessages()
            }.onFailure { setError(it.message ?: "Failed to clear messages") }
        }
    }

    override fun setUiVisible(visible: Boolean) {
        uiVisible = visible
    }

    override fun clearError() {
        _uiState.value = _uiState.value.copy(lastError = null)
    }

    private fun setError(msg: String) {
        _uiState.value = _uiState.value.copy(lastError = msg)
    }

    private fun handleManagerEvent(evt: ArmadaEvent) {
        when (evt) {
            is ArmadaEvent.PeerStateChanged -> Log.i(tag, "peer ${evt.deviceId} state -> ${evt.state}")
            is ArmadaEvent.PairingRequested -> showPairingNotification(evt)
            is ArmadaEvent.Paired -> nm.cancel(pairingNotifId(evt.deviceId))
            is ArmadaEvent.PairingRejected -> nm.cancel(pairingNotifId(evt.deviceId))
            is ArmadaEvent.TransferOffered -> Log.i(
                tag,
                "transfer ${evt.transfer.transferId} (${evt.transfer.direction}) started: ${evt.transfer.items.size} file(s), ${evt.transfer.totalBytes} bytes",
            )
            is ArmadaEvent.TransferProgress -> showTransferProgressNotification(evt)
            is ArmadaEvent.TransferCompleted -> {
                Log.i(tag, "transfer ${evt.transfer.transferId} completed (${evt.transfer.bytesTransferred} bytes)")
                showTransferDoneNotification(evt.transfer.transferId, "Received/sent ${evt.transfer.items.size} file(s)")
            }
            is ArmadaEvent.TransferFailed -> {
                Log.w(tag, "transfer ${evt.transfer.transferId} failed: ${evt.transfer.error}")
                showTransferDoneNotification(evt.transfer.transferId, "Transfer failed: ${evt.transfer.error ?: "error"}")
            }
            is ArmadaEvent.TransferCancelled -> {
                Log.i(tag, "transfer ${evt.transfer.transferId} cancelled: ${evt.transfer.error}")
                nm.cancel(transferNotifId(evt.transfer.transferId))
            }
            is ArmadaEvent.MessageReceived -> {
                if (!uiVisible && latestSettings.notifyMessages) {
                    showMessageNotification(evt)
                }
            }
            is ArmadaEvent.UrlShared -> {
                val url = validateAndNormalizeShareUrl(evt.share.url) ?: return
                if (uiVisible) {
                    val opened = runCatching {
                        startActivity(
                            Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                            },
                        )
                    }.isSuccess
                    if (!opened) {
                        showSharedLinkNotification(evt, url)
                    }
                } else {
                    showSharedLinkNotification(evt, url)
                }
            }
            is ArmadaEvent.SmsNotificationDismissed -> {
                ArmadaNotificationListenerService.cancelPhoneNotification(evt.dismissed.notificationKey)
            }
            is ArmadaEvent.SmsReplyRequested -> {
                scope.launch {
                    val result = smsDispatcher.dispatchReply(evt.request)
                    runCatching { manager.sendSmsReplyResult(evt.deviceId, result) }
                }
            }
            is ArmadaEvent.SmsConversationsRequested -> {
                registerSmsContentObserverIfPermitted()
                scope.launch {
                    val convs = smsRepo.loadConversations(evt.request.limit.coerceIn(1, 200))
                    val resp = SmsConversationsResponsePayload(
                        requestId = evt.request.requestId,
                        conversations = convs,
                        hasSmsHistoryPermission = smsRepo.hasReadSms(),
                        hasSendSmsPermission = smsRepo.hasSendSms(),
                        hasNotificationAccess = smsRepo.hasNotificationAccess(),
                    )
                    runCatching { manager.sendSmsConversationsResponse(evt.deviceId, resp) }
                }
            }
            is ArmadaEvent.SmsMessagesRequested -> {
                registerSmsContentObserverIfPermitted()
                activeSmsWatchedThread = evt.deviceId to evt.request.threadKey
                scope.launch {
                    val (msgs, hasMore) = smsRepo.loadThreadMessages(
                        threadKey = evt.request.threadKey,
                        limit = evt.request.limit.coerceIn(1, 200),
                        beforeTsMs = evt.request.beforeTsMs,
                    )
                    val resp = SmsMessagesResponsePayload(
                        requestId = evt.request.requestId,
                        threadKey = evt.request.threadKey,
                        messages = msgs,
                        hasMore = hasMore,
                    )
                    runCatching { manager.sendSmsMessagesResponse(evt.deviceId, resp) }
                }
            }
            is ArmadaEvent.SecurityError -> {
                Log.w(tag, "security error (${evt.code}): ${evt.message}")
                setError("Security error (${evt.code}): ${evt.message}")
            }
            else -> Unit
        }
    }

    private fun createNotificationChannels() {
        val serviceChan = NotificationChannel(
            CHANNEL_SERVICE,
            "Armada Background Service",
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = "Keeps device discovery and paired connections active"
        }
        val pairingChan = NotificationChannel(
            CHANNEL_PAIRING,
            "Pairing Requests",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "Incoming device pairing approvals"
        }
        val transferChan = NotificationChannel(
            CHANNEL_TRANSFERS,
            "File Transfers",
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = "Incoming and outgoing file transfer progress"
        }
        val messagesChan = NotificationChannel(
            CHANNEL_MESSAGES,
            "Messages",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = "Incoming text snippets from paired devices"
        }
        val linksChan = NotificationChannel(
            CHANNEL_LINKS,
            "Shared Links",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "Links shared from paired devices"
        }
        nm.createNotificationChannels(listOf(serviceChan, pairingChan, transferChan, messagesChan, linksChan))
    }

    private fun buildServiceNotification(text: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_SERVICE)
            .setContentTitle("Armada")
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_stat_armada)
            .setOngoing(true)
            .setContentIntent(openIntent)
            .build()
    }

    private fun promoteForeground(text: String) {
        val notif = buildServiceNotification(text)
        startForeground(NOTIF_SERVICE_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
    }

    private fun updateOngoingNotification(state: ArmadaUiState) {
        if (!canPostNotifications()) return
        val online = state.peers.count { it.paired && it.state == ConnectionState.CONNECTED_AUTHENTICATED }
        val paired = state.peers.count { it.paired }
        val text = if (paired == 0) {
            "Ready for nearby devices"
        } else {
            "$online of $paired paired device(s) online"
        }
        runCatching { nm.notify(NOTIF_SERVICE_ID, buildServiceNotification(text)) }
    }

    private fun showPairingNotification(evt: ArmadaEvent.PairingRequested) {
        if (!canPostNotifications()) return
        val approveIntent = PendingIntent.getBroadcast(
            this,
            evt.deviceId.hashCode(),
            Intent(this, PairingActionReceiver::class.java).apply {
                action = ACTION_APPROVE_PAIR
                putExtra(EXTRA_DEVICE_ID, evt.deviceId)
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val rejectIntent = PendingIntent.getBroadcast(
            this,
            evt.deviceId.hashCode() + 1,
            Intent(this, PairingActionReceiver::class.java).apply {
                action = ACTION_REJECT_PAIR
                putExtra(EXTRA_DEVICE_ID, evt.deviceId)
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val openIntent = PendingIntent.getActivity(
            this,
            evt.deviceId.hashCode() + 2,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notif = NotificationCompat.Builder(this, CHANNEL_PAIRING)
            .setSmallIcon(R.drawable.ic_stat_armada)
            .setContentTitle("Pair with ${evt.deviceName}?")
            .setContentText("Verification code: ${evt.verificationCode}")
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setContentIntent(openIntent)
            .addAction(0, "Approve", approveIntent)
            .addAction(0, "Reject", rejectIntent)
            .build()
        runCatching { nm.notify(pairingNotifId(evt.deviceId), notif) }
    }

    private fun showTransferProgressNotification(evt: ArmadaEvent.TransferProgress) {
        if (!canPostNotifications() || !latestSettings.notifyTransfers) return
        val t = evt.transfer
        val max = t.totalBytes.coerceAtLeast(1L)
        val pct = ((t.bytesTransferred * 100L) / max).toInt().coerceIn(0, 100)
        val notif = NotificationCompat.Builder(this, CHANNEL_TRANSFERS)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle("Armada file transfer")
            .setContentText("${t.items.size} file(s) • $pct%")
            .setProgress(100, pct, false)
            .setOngoing(true)
            .build()
        runCatching { nm.notify(transferNotifId(t.transferId), notif) }
    }

    private fun showTransferDoneNotification(transferId: String, msg: String) {
        if (!canPostNotifications() || !latestSettings.notifyTransfers) return
        val notif = NotificationCompat.Builder(this, CHANNEL_TRANSFERS)
            .setSmallIcon(android.R.drawable.stat_sys_download_done)
            .setContentTitle("Armada")
            .setContentText(msg)
            .setAutoCancel(true)
            .build()
        runCatching { nm.notify(transferNotifId(transferId), notif) }
    }

    private fun showMessageNotification(evt: ArmadaEvent.MessageReceived) {
        if (!canPostNotifications() || !latestSettings.notifyMessages) return
        val msg = evt.message
        val senderName = _uiState.value.peers
            .firstOrNull { it.deviceId == msg.deviceId }
            ?.deviceName
            ?: msg.deviceId
        val openIntent = PendingIntent.getActivity(
            this,
            messageNotifId(msg.deviceId),
            Intent(this, MainActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                putExtra(EXTRA_OPEN_MESSAGES_DEVICE_ID, msg.deviceId)
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val previewAllowed = latestSettings.showMessagePreview
        val bodyText = if (previewAllowed) msg.text else "New message received"
        val builder = NotificationCompat.Builder(this, CHANNEL_MESSAGES)
            .setSmallIcon(R.drawable.ic_stat_armada)
            .setContentTitle(senderName)
            .setContentText(bodyText)
            .setAutoCancel(true)
            .setContentIntent(openIntent)
        if (previewAllowed) {
            builder.setStyle(NotificationCompat.BigTextStyle().bigText(msg.text))
        }
        runCatching { nm.notify(messageNotifId(msg.id), builder.build()) }
    }

    private fun showSharedLinkNotification(evt: ArmadaEvent.UrlShared, validatedUrl: String) {
        if (!canPostNotifications()) return
        val senderName = _uiState.value.peers
            .firstOrNull { it.deviceId == evt.share.deviceId }
            ?.deviceName
            ?: evt.share.deviceId
        val openIntent = PendingIntent.getActivity(
            this,
            linkNotifId(evt.share.shareId),
            Intent(Intent.ACTION_VIEW, Uri.parse(validatedUrl)).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val bodyText = evt.share.title?.takeIf { it.isNotBlank() } ?: validatedUrl
        val notif = NotificationCompat.Builder(this, CHANNEL_LINKS)
            .setSmallIcon(R.drawable.ic_stat_armada)
            .setContentTitle("Link from $senderName")
            .setContentText(bodyText)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setContentIntent(openIntent)
            .build()
        runCatching { nm.notify(linkNotifId(evt.share.shareId), notif) }
    }

    private fun canPostNotifications(): Boolean {
        if (Build.VERSION.SDK_INT >= 33) {
            return ContextCompat.checkSelfPermission(this, android.Manifest.permission.POST_NOTIFICATIONS) ==
                android.content.pm.PackageManager.PERMISSION_GRANTED
        }
        return true
    }

    companion object {
        const val CHANNEL_SERVICE = "armada_service"
        const val CHANNEL_PAIRING = "armada_pairing"
        const val CHANNEL_TRANSFERS = "armada_transfers"
        const val CHANNEL_MESSAGES = "armada_messages"
        const val CHANNEL_LINKS = "armada_links"
        const val NOTIF_SERVICE_ID = 1001
        const val ACTION_APPROVE_PAIR = "com.gammagamma.armada.ACTION_APPROVE_PAIR"
        const val ACTION_REJECT_PAIR = "com.gammagamma.armada.ACTION_REJECT_PAIR"
        const val EXTRA_DEVICE_ID = "device_id"
        const val EXTRA_OPEN_MESSAGES_DEVICE_ID = "open_messages_device_id"

        private fun pairingNotifId(deviceId: String): Int = 2000 + (deviceId.hashCode() and 0x0fff)
        private fun transferNotifId(transferId: String): Int = 4000 + (transferId.hashCode() and 0x0fff)
        private fun messageNotifId(id: String): Int = 6000 + (id.hashCode() and 0x0fff)
        private fun linkNotifId(id: String): Int = 8000 + (id.hashCode() and 0x0fff)

        fun start(context: Context) {
            ContextCompat.startForegroundService(
                context,
                Intent(context, ArmadaForegroundService::class.java),
            )
        }
    }
}

private class ContentUriInputSource(
    private val resolver: ContentResolver,
    private val uri: Uri,
) : FileInputSource {
    override val name: String
    override val size: Long
    override val mimeType: String? = resolver.getType(uri)

    init {
        var resolvedName: String? = null
        var resolvedSize: Long = -1L
        resolver.query(
            uri,
            arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
            null,
            null,
            null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) {
                val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIdx >= 0) resolvedName = cursor.getString(nameIdx)
                val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) resolvedSize = cursor.getLong(sizeIdx)
            }
        }
        if (resolvedSize < 0L) {
            resolvedSize = runCatching {
                resolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: -1L
            }.getOrDefault(-1L)
        }
        if (resolvedSize < 0L) {
            resolvedSize = resolver.openInputStream(uri)?.use { stream ->
                val buf = ByteArray(16384)
                var total = 0L
                while (true) {
                    val n = stream.read(buf)
                    if (n < 0) break
                    total += n
                }
                total
            } ?: 0L
        }
        name = resolvedName ?: uri.lastPathSegment ?: "shared_file"
        size = resolvedSize
    }

    override fun openStream(): InputStream =
        resolver.openInputStream(uri) ?: throw IllegalStateException("cannot open URI $uri")
}

private class AndroidDownloadsOutputSink(
    private val context: Context,
    private val locationProvider: () -> DownloadLocation,
) : FileOutputSink {
    override fun createSession(
        transferId: String,
        fileId: String,
        sanitizedName: String,
        expectedSize: Long,
    ): OutputFileSession = when (val loc = locationProvider()) {
        DownloadLocation.PrimaryDownloads -> createMediaStoreSession(
            relativePath = Environment.DIRECTORY_DOWNLOADS,
            displayPrefix = "Downloads",
            sanitizedName = sanitizedName,
        )
        DownloadLocation.DownloadsArmada -> createMediaStoreSession(
            relativePath = "${Environment.DIRECTORY_DOWNLOADS}/Armada",
            displayPrefix = "Downloads/Armada",
            sanitizedName = sanitizedName,
        )
        is DownloadLocation.CustomTree -> createSafTreeSession(loc, sanitizedName)
    }

    private fun createMediaStoreSession(
        relativePath: String,
        displayPrefix: String,
        sanitizedName: String,
    ): OutputFileSession {
        val resolver = context.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, sanitizedName)
            put(MediaStore.MediaColumns.RELATIVE_PATH, relativePath)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: throw IOException("Failed to create download entry in $displayPrefix for $sanitizedName")
        val rawStream = try {
            resolver.openOutputStream(uri)
                ?: throw IOException("Cannot open output stream for $uri")
        } catch (t: Throwable) {
            runCatching { resolver.delete(uri, null, null) }
            throw t
        }
        val bos = BufferedOutputStream(rawStream)
        var committed = false

        return object : OutputFileSession {
            override val outputStream: OutputStream = bos

            override fun commit(): String {
                bos.flush()
                bos.close()
                val doneValues = ContentValues().apply {
                    put(MediaStore.MediaColumns.IS_PENDING, 0)
                }
                resolver.update(uri, doneValues, null, null)
                committed = true
                val finalName = queryDisplayName(resolver, uri) ?: sanitizedName
                return "$displayPrefix/$finalName"
            }

            override fun abort() {
                if (committed) return
                runCatching { bos.close() }
                runCatching { resolver.delete(uri, null, null) }
            }
        }
    }

    private fun createSafTreeSession(
        location: DownloadLocation.CustomTree,
        sanitizedName: String,
    ): OutputFileSession {
        val treeUri = Uri.parse(location.treeUriString)
        if (!hasPersistedWritePermission(context, treeUri)) {
            throw IOException(
                "No write permission for ${location.displayLabel}. Please re-select Download Location in Settings.",
            )
        }
        val parentDocId = runCatching { DocumentsContract.getTreeDocumentId(treeUri) }.getOrElse { err ->
            throw IOException("Invalid folder URI for ${location.displayLabel}", err)
        }
        val parentDocUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, parentDocId)
        val resolver = context.contentResolver
        val mimeType = resolveSafMimeType(sanitizedName)

        var createErr: Throwable? = null
        var docUri = try {
            DocumentsContract.createDocument(resolver, parentDocUri, mimeType, sanitizedName)
        } catch (t: Throwable) {
            createErr = t
            null
        }
        if (docUri == null && mimeType == "*/*") {
            docUri = try {
                DocumentsContract.createDocument(
                    resolver,
                    parentDocUri,
                    "application/octet-stream",
                    sanitizedName,
                )
            } catch (t: Throwable) {
                createErr = t
                null
            }
        }
        val resolvedDocUri = docUri ?: throw IOException(
            "Cannot write to ${location.displayLabel}. Please re-select Download Location in Settings.",
            createErr,
        )

        val rawStream = try {
            resolver.openOutputStream(resolvedDocUri, "w")
                ?: throw IOException("Cannot open output stream for $resolvedDocUri")
        } catch (t: Throwable) {
            runCatching { DocumentsContract.deleteDocument(resolver, resolvedDocUri) }
            throw t
        }
        val bos = BufferedOutputStream(rawStream)
        var committed = false

        return object : OutputFileSession {
            override val outputStream: OutputStream = bos

            override fun commit(): String {
                bos.flush()
                bos.close()
                committed = true
                val finalName = queryDisplayName(resolver, resolvedDocUri) ?: sanitizedName
                return "${location.displayLabel}/$finalName"
            }

            override fun abort() {
                if (committed) return
                runCatching { bos.close() }
                runCatching { DocumentsContract.deleteDocument(resolver, resolvedDocUri) }
            }
        }
    }

    private fun queryDisplayName(resolver: ContentResolver, uri: Uri): String? = runCatching {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0 && !cursor.isNull(idx)) cursor.getString(idx) else null
            } else {
                null
            }
        }
    }.getOrNull()
}
