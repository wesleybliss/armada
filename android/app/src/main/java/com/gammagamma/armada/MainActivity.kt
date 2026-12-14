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
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.service.ArmadaController
import com.gammagamma.armada.service.ArmadaForegroundService
import com.gammagamma.armada.service.ArmadaUiState
import com.gammagamma.armada.ui.ArmadaScreen
import com.gammagamma.armada.ui.ArmadaTheme
import kotlinx.coroutines.flow.MutableStateFlow

class MainActivity : ComponentActivity() {
    private var controller by mutableStateOf<ArmadaController?>(null)
    private var notificationsGranted by mutableStateOf(true)
    private var batteryOptIgnored by mutableStateOf(true)
    private var pendingShareUris by mutableStateOf<List<Uri>>(emptyList())
    private var sendTargetDeviceId: String? = null

    private val conn = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
            controller = (service as? ArmadaForegroundService.LocalBinder)?.controller()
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

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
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
                    onCancelTransfer = { id -> controller?.cancelTransfer(id) },
                    onClearError = { controller?.clearError() },
                    onRequestNotifications = { requestNotificationPermission() },
                    onRequestBatteryOpt = { requestIgnoreBatteryOptimizations() },
                    sharedFileCount = pendingShareUris.size,
                    onlinePairedPeers = onlinePaired,
                    onShareToDevice = { deviceId ->
                        val uris = pendingShareUris
                        pendingShareUris = emptyList()
                        if (uris.isNotEmpty()) {
                            controller?.sendFiles(deviceId, uris)
                        }
                    },
                    onDismissShare = { pendingShareUris = emptyList() },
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
        bindService(
            Intent(this, ArmadaForegroundService::class.java),
            conn,
            Context.BIND_AUTO_CREATE,
        )
        refreshPermissionState()
    }

    override fun onStop() {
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
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    private fun requestIgnoreBatteryOptimizations() {
        runCatching {
            startActivity(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
                    data = Uri.parse("package:$packageName")
                },
            )
        }
    }

    private fun handleShareIntent(intent: Intent?) {
        if (intent == null) return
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
        }
    }
}
