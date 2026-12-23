package com.gammagamma.armada

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.PowerManager
import android.provider.DocumentsContract
import android.provider.Settings
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import com.gammagamma.armada.data.DownloadLocation
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.service.ArmadaController
import com.gammagamma.armada.service.ArmadaForegroundService
import com.gammagamma.armada.service.ArmadaUiState
import com.gammagamma.armada.sms.SmsNotificationBridge
import com.gammagamma.armada.ui.ArmadaScreen
import com.gammagamma.armada.ui.ArmadaTheme
import kotlinx.coroutines.flow.MutableStateFlow

class MainActivity : ComponentActivity() {
    private var controller by mutableStateOf<ArmadaController?>(null)
    private var notificationsGranted by mutableStateOf(true)
    private var batteryOptIgnored by mutableStateOf(true)
    private var notificationAccessGranted by mutableStateOf(false)
    private var smsPermissionsGranted by mutableStateOf(false)
    private var pendingShareUris by mutableStateOf<List<Uri>>(emptyList())
    private var pendingShareText by mutableStateOf<String?>(null)
    private var pendingShareLink by mutableStateOf<SharedLink?>(null)
    private var finishAfterLinkShare by mutableStateOf(false)
    private var openMessagesDeviceId by mutableStateOf<String?>(null)
    private var activityStarted = false
    private var sendTargetDeviceId: String? = null
    private var pendingCustomDownloadTreeUri: Uri? = null
    private var pendingError: String? = null

    private val conn = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
            val bound = (service as? ArmadaForegroundService.LocalBinder)?.controller()
            controller = bound
            bound?.setUiVisible(activityStarted)
            pendingCustomDownloadTreeUri?.let { uri ->
                pendingCustomDownloadTreeUri = null
                bound?.setCustomDownloadTree(uri)
            }
            pendingError?.let { msg ->
                pendingError = null
                bound?.reportError(msg)
            }
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            controller = null
        }
    }

    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) {
        refreshPermissionState()
    }

    private val smsPermissionsLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        refreshPermissionState()
    }

    private val batteryOptimizationLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) {
        refreshPermissionState()
    }

    private val openDocumentsLauncher = registerForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
        val deviceId = sendTargetDeviceId
        sendTargetDeviceId = null
        if (deviceId == null || uris.isEmpty()) return@registerForActivityResult
        uris.forEach { uri ->
            runCatching {
                contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION,
                )
            }
        }
        controller?.sendFiles(deviceId, uris)
    }

    private val openDocumentTreeLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocumentTree(),
    ) { uri ->
        if (uri == null) return@registerForActivityResult
        val tookPermission = runCatching {
            contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        }.isSuccess
        if (!tookPermission) {
            val msg = "Selected folder does not grant persistent write access. Please choose another folder."
            val active = controller
            if (active != null) active.reportError(msg) else pendingError = msg
            return@registerForActivityResult
        }
        val active = controller
        if (active != null) {
            active.setCustomDownloadTree(uri)
        } else {
            pendingCustomDownloadTreeUri = uri
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        ArmadaForegroundService.start(this)
        refreshPermissionState()
        handleShareIntent(intent)

        setContent {
            val unboundState = remember { MutableStateFlow(ArmadaUiState()) }
            val state by (controller?.uiState ?: unboundState).collectAsState()
            val onlinePaired = state.peers.filter {
                it.paired && it.state == ConnectionState.CONNECTED_AUTHENTICATED
            }

            ArmadaTheme {
                ArmadaScreen(
                    state = state,
                    notificationsGranted = notificationsGranted,
                    batteryOptIgnored = batteryOptIgnored,
                    notificationAccessGranted = notificationAccessGranted,
                    smsPermissionsGranted = smsPermissionsGranted,
                    onRefresh = { controller?.triggerDiscovery() },
                    onConnectByAddress = { addr -> controller?.requestPairByAddress(addr) },
                    onApprovePair = { id -> controller?.approvePair(id) },
                    onRejectPair = { id -> controller?.rejectPair(id) },
                    onRequestPair = { id -> controller?.requestPair(id) },
                    onUnpair = { id -> controller?.unpairDevice(id) },
                    onSendFiles = { deviceId ->
                        sendTargetDeviceId = deviceId
                        openDocumentsLauncher.launch(arrayOf("*/*"))
                    },
                    onSendMessage = { deviceId, text -> controller?.sendMessage(deviceId, text) },
                    onCancelTransfer = { id -> controller?.cancelTransfer(id) },
                    onClearError = { controller?.clearError() },
                    onRequestNotifications = { requestNotificationPermission() },
                    onRequestBatteryOpt = { requestIgnoreBatteryOptimizations() },
                    initialMessagesDeviceId = openMessagesDeviceId,
                    onConsumeInitialMessagesDeviceId = { openMessagesDeviceId = null },
                    sharedFileCount = pendingShareUris.size,
                    sharedText = pendingShareText,
                    sharedLink = pendingShareLink,
                    onlinePairedPeers = onlinePaired,
                    onShareToDevice = { deviceId ->
                        val uris = pendingShareUris
                        pendingShareUris = emptyList()
                        if (uris.isNotEmpty()) {
                            controller?.sendFiles(deviceId, uris)
                        }
                    },
                    onDismissShare = { pendingShareUris = emptyList() },
                    onShareTextToDevice = { deviceId ->
                        val text = pendingShareText
                        pendingShareText = null
                        if (!text.isNullOrBlank()) {
                            controller?.sendMessage(deviceId, text)
                            openMessagesDeviceId = deviceId
                        }
                    },
                    onDismissSharedText = { pendingShareText = null },
                    onShareLinkToDevice = { deviceId ->
                        val link = pendingShareLink
                        pendingShareLink = null
                        if (link != null) {
                            val peerName = onlinePaired.firstOrNull { it.deviceId == deviceId }?.deviceName ?: "device"
                            controller?.shareUrl(deviceId, link.url, link.title)
                            Toast.makeText(this@MainActivity, "Opening link on $peerName", Toast.LENGTH_SHORT).show()
                        }
                        if (finishAfterLinkShare) {
                            finishAfterLinkShare = false
                            finish()
                        }
                    },
                    onSendSharedLinkAsText = {
                        val raw = pendingShareLink?.rawText
                        pendingShareLink = null
                        finishAfterLinkShare = false
                        if (!raw.isNullOrBlank()) {
                            pendingShareText = raw
                        }
                    },
                    onDismissSharedLink = {
                        pendingShareLink = null
                        finishAfterLinkShare = false
                    },
                    onUpdateDeviceName = { name -> controller?.updateDeviceName(name) },
                    onSetMessageStorageMode = { mode -> controller?.setMessageStorageMode(mode) },
                    onSetNotifyMessages = { enabled -> controller?.setNotifyMessages(enabled) },
                    onSetShowMessagePreview = { enabled -> controller?.setShowMessagePreview(enabled) },
                    onSetNotifyTransfers = { enabled -> controller?.setNotifyTransfers(enabled) },
                    onSetMirrorSmsNotifications = { enabled -> controller?.setMirrorSmsNotifications(enabled) },
                    onSetEnableTailscale = { enabled -> controller?.setEnableTailscale(enabled) },
                    onSetAllowPeerRelay = { enabled -> controller?.setAllowPeerRelay(enabled) },
                    onUpdatePeerAccessConfig = { deviceId, cfg -> controller?.updatePeerAccessConfig(deviceId, cfg) },
                    onConnectPeerViaRoute = { deviceId, routeId -> controller?.connectPeerViaRoute(deviceId, routeId) },
                    onOpenNotificationAccessSettings = { openNotificationListenerSettings() },
                    onRequestSmsPermissions = { requestSmsPermissions() },
                    onSetDownloadLocation = { loc -> controller?.setDownloadLocation(loc) },
                    onPickCustomDownloadFolder = { launchCustomDownloadFolderPicker() },
                    onClearMessages = { controller?.clearMessages() },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleShareIntent(intent)
    }

    override fun onStart() {
        super.onStart()
        activityStarted = true
        controller?.setUiVisible(true)
        bindService(
            Intent(this, ArmadaForegroundService::class.java),
            conn,
            Context.BIND_AUTO_CREATE,
        )
        refreshPermissionState()
    }

    override fun onResume() {
        super.onResume()
        refreshPermissionState()
    }

    override fun onStop() {
        activityStarted = false
        controller?.setUiVisible(false)
        super.onStop()
        runCatching { unbindService(conn) }
    }

    private fun refreshPermissionState() {
        notificationsGranted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
        val pm = getSystemService(PowerManager::class.java)
        batteryOptIgnored = pm?.isIgnoringBatteryOptimizations(packageName) == true
        notificationAccessGranted = SmsNotificationBridge.listenerConnected.get() ||
            NotificationManagerCompat.getEnabledListenerPackages(this).contains(packageName)
        smsPermissionsGranted = listOf(
            Manifest.permission.READ_SMS,
            Manifest.permission.SEND_SMS,
            Manifest.permission.RECEIVE_SMS,
            Manifest.permission.READ_CONTACTS,
        ).all { perm ->
            ContextCompat.checkSelfPermission(this, perm) == PackageManager.PERMISSION_GRANTED
        }
    }

    private fun openNotificationListenerSettings() {
        runCatching {
            startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
        }.onFailure { err ->
            val msg = err.message ?: "Unable to open Notification Access settings"
            val active = controller
            if (active != null) active.reportError(msg) else pendingError = msg
        }
    }

    private fun requestSmsPermissions() {
        smsPermissionsLauncher.launch(
            arrayOf(
                Manifest.permission.READ_SMS,
                Manifest.permission.SEND_SMS,
                Manifest.permission.RECEIVE_SMS,
                Manifest.permission.READ_CONTACTS,
            ),
        )
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    private fun requestIgnoreBatteryOptimizations() {
        refreshPermissionState()
        if (batteryOptIgnored) return

        val hasDirectRequestPermission = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
        ) == PackageManager.PERMISSION_GRANTED

        var lastError: Throwable? = null
        for (spec in batteryOptimizationIntentSpecs(packageName, hasDirectRequestPermission)) {
            val intent = Intent(spec.action).apply {
                spec.dataUri?.let { data = Uri.parse(it) }
            }
            val result = runCatching { batteryOptimizationLauncher.launch(intent) }
            if (result.isSuccess) return
            lastError = result.exceptionOrNull()
        }

        val msg = lastError?.message ?: "Unable to open battery optimization settings"
        val active = controller
        if (active != null) active.reportError(msg) else pendingError = msg
    }

    private fun launchCustomDownloadFolderPicker() {
        val currentLoc = controller?.uiState?.value?.settings?.downloadLocation
        val initialUri = if (currentLoc is DownloadLocation.CustomTree) {
            runCatching {
                val treeUri = Uri.parse(currentLoc.treeUriString)
                DocumentsContract.buildDocumentUriUsingTree(
                    treeUri,
                    DocumentsContract.getTreeDocumentId(treeUri),
                )
            }.getOrNull()
        } else {
            null
        }
        runCatching {
            openDocumentTreeLauncher.launch(initialUri)
        }.onFailure { err ->
            val msg = err.message ?: "No system folder picker available"
            val active = controller
            if (active != null) active.reportError(msg) else pendingError = msg
        }
    }

    private fun handleShareIntent(intent: Intent?) {
        if (intent == null) return
        val msgDeviceId = intent.getStringExtra(ArmadaForegroundService.EXTRA_OPEN_MESSAGES_DEVICE_ID)
        if (!msgDeviceId.isNullOrBlank()) {
            openMessagesDeviceId = msgDeviceId
        }
        val uris = when (intent.action) {
            Intent.ACTION_SEND -> {
                val uri = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                if (uri != null) listOf(uri) else emptyList()
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                    ?.filterNotNull()
                    .orEmpty()
            }
            else -> emptyList()
        }
        if (uris.isNotEmpty()) {
            pendingShareUris = uris
            pendingShareText = null
            pendingShareLink = null
            finishAfterLinkShare = false
        } else if (intent.action == Intent.ACTION_SEND) {
            val shared = intent.getStringExtra(Intent.EXTRA_TEXT)
                ?: intent.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()
            val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)
                ?: intent.getStringExtra(Intent.EXTRA_TITLE)
            if (!shared.isNullOrBlank()) {
                pendingShareUris = emptyList()
                val extracted = extractSharedLink(shared, subject)
                if (extracted != null) {
                    pendingShareLink = extracted
                    pendingShareText = null
                    finishAfterLinkShare = true
                } else {
                    pendingShareText = shared
                    pendingShareLink = null
                    finishAfterLinkShare = false
                }
            }
        }
    }
}

internal data class BatteryOptimizationIntentSpec(
    val action: String,
    val dataUri: String? = null,
)

internal fun batteryOptimizationIntentSpecs(
    packageName: String,
    hasDirectRequestPermission: Boolean,
): List<BatteryOptimizationIntentSpec> = buildList {
    if (hasDirectRequestPermission) {
        add(
            BatteryOptimizationIntentSpec(
                action = Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                dataUri = "package:$packageName",
            ),
        )
    }
    add(BatteryOptimizationIntentSpec(action = Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
    add(
        BatteryOptimizationIntentSpec(
            action = Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            dataUri = "package:$packageName",
        ),
    )
}
