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
import android.net.Uri
import android.os.Binder
import android.os.Build
import android.os.Environment
import android.os.IBinder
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
import com.gammagamma.armada.data.RoomMessageStore
import com.gammagamma.armada.data.SettingsRepository
import com.gammagamma.armada.data.defaultAndroidDeviceName
import com.gammagamma.armada.manager.ArmadaConfig
import com.gammagamma.armada.manager.ArmadaEvent
import com.gammagamma.armada.manager.ArmadaManager
import com.gammagamma.armada.platform.AndroidBatteryProvider
import com.gammagamma.armada.platform.AndroidNetworkMonitor
import com.gammagamma.armada.platform.NsdMdnsProvider
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.store.EPHEMERAL_MAX_MESSAGES
import com.gammagamma.armada.store.InMemoryMessageStore
import com.gammagamma.armada.store.MessageStorageMode
import com.gammagamma.armada.transfer.DirectoryFileOutputSink
import com.gammagamma.armada.transfer.FileInputSource
import com.gammagamma.armada.transfer.FileOutputSink
import com.gammagamma.armada.transfer.OutputFileSession
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import java.io.BufferedOutputStream
import java.io.File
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
    private var messageDb: ArmadaMessageDatabase? = null

    private val _uiState = MutableStateFlow(ArmadaUiState())
    override val uiState: StateFlow<ArmadaUiState> = _uiState.asStateFlow()

    @Volatile
    private var managerStarted = false

    @Volatile
    private var uiVisible = false

    @Volatile
    private var latestSettings = AndroidSettings()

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
        val outputSink = AndroidDownloadsOutputSink(applicationContext)

        val deviceName = defaultAndroidDeviceName()
        settingsRepo = SettingsRepository(applicationContext, deviceName)
        latestSettings = AndroidSettings(deviceName = deviceName)
        manager = ArmadaManager(
            config = ArmadaConfig(
                deviceName = deviceName,
                deviceType = DeviceType.ANDROID,
            ),
            identityStore = identityStore,
            pairedStore = pairedStore,
            outputSink = outputSink,
            mdnsProvider = nsdProvider,
            batteryProvider = batteryProvider,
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
                manager.connectByAddress(HostPort.parse(address))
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
                manager.requestPairByAddress(HostPort.parse(address))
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
        nm.createNotificationChannels(listOf(serviceChan, pairingChan, transferChan, messagesChan))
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
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIF_SERVICE_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } else {
            startForeground(NOTIF_SERVICE_ID, notif)
        }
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
        const val NOTIF_SERVICE_ID = 1001
        const val ACTION_APPROVE_PAIR = "com.gammagamma.armada.ACTION_APPROVE_PAIR"
        const val ACTION_REJECT_PAIR = "com.gammagamma.armada.ACTION_REJECT_PAIR"
        const val EXTRA_DEVICE_ID = "device_id"
        const val EXTRA_OPEN_MESSAGES_DEVICE_ID = "open_messages_device_id"

        private fun pairingNotifId(deviceId: String): Int = 2000 + (deviceId.hashCode() and 0x0fff)
        private fun transferNotifId(transferId: String): Int = 4000 + (transferId.hashCode() and 0x0fff)
        private fun messageNotifId(id: String): Int = 6000 + (id.hashCode() and 0x0fff)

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

private class AndroidDownloadsOutputSink(private val context: Context) : FileOutputSink {
    private val legacyFallback = DirectoryFileOutputSink(
        File(
            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
            "Armada",
        ),
    )

    override fun createSession(
        transferId: String,
        fileId: String,
        sanitizedName: String,
        expectedSize: Long,
    ): OutputFileSession {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return legacyFallback.createSession(transferId, fileId, sanitizedName, expectedSize)
        }

        val resolver = context.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, sanitizedName)
            put(MediaStore.MediaColumns.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/Armada")
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: return legacyFallback.createSession(transferId, fileId, sanitizedName, expectedSize)
        val rawStream = resolver.openOutputStream(uri)
            ?: run {
                resolver.delete(uri, null, null)
                return legacyFallback.createSession(transferId, fileId, sanitizedName, expectedSize)
            }
        val bos = BufferedOutputStream(rawStream)

        return object : OutputFileSession {
            override val outputStream: OutputStream = bos

            override fun commit(): String {
                bos.flush()
                bos.close()
                val doneValues = ContentValues().apply {
                    put(MediaStore.MediaColumns.IS_PENDING, 0)
                }
                resolver.update(uri, doneValues, null, null)
                return "Downloads/Armada/$sanitizedName"
            }

            override fun abort() {
                runCatching { bos.close() }
                runCatching { resolver.delete(uri, null, null) }
            }
        }
    }
}
