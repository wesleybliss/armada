package com.gammagamma.armada.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.BatteryChargingFull
import androidx.compose.material.icons.filled.BatteryFull
import androidx.compose.material.icons.filled.Cancel
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Computer
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.ContentPaste
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Laptop
import androidx.compose.material.icons.filled.Link
import androidx.compose.material.icons.filled.OpenInBrowser
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Smartphone
import androidx.compose.material.icons.filled.Sms
import androidx.compose.material.icons.filled.TabletAndroid
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.gammagamma.armada.SharedLink
import com.gammagamma.armada.data.DownloadLocation
import com.gammagamma.armada.manager.LocalInfo
import com.gammagamma.armada.manager.MessageDirection
import com.gammagamma.armada.manager.MessageRecord
import com.gammagamma.armada.manager.PeerSnapshot
import com.gammagamma.armada.manager.PendingPairInfo
import com.gammagamma.armada.protocol.BatteryState
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.service.ArmadaUiState
import com.gammagamma.armada.store.MessageStorageMode
import com.gammagamma.armada.store.PeerAccessConfig
import com.gammagamma.armada.tailscale.ConnectionTransport
import com.gammagamma.armada.tailscale.isTailscaleHost
import com.gammagamma.armada.transfer.TransferDirection
import com.gammagamma.armada.transfer.TransferSnapshot
import com.gammagamma.armada.transfer.TransferStatus
import kotlinx.coroutines.launch
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.max

internal val HOME_HORIZONTAL_PADDING = 16.dp
internal val PAIRED_GRID_SPACING = 12.dp
internal val PAIRED_GRID_MIN_CARD_WIDTH = 340.dp

internal fun pairedDeviceGridColumns(
    availableWidth: Dp,
    horizontalPadding: Dp = HOME_HORIZONTAL_PADDING,
    spacing: Dp = PAIRED_GRID_SPACING,
    minCardWidth: Dp = PAIRED_GRID_MIN_CARD_WIDTH,
): Int {
    val contentWidth = availableWidth - horizontalPadding * 2
    if (minCardWidth <= 0.dp || contentWidth <= minCardWidth) return 1
    return ((contentWidth + spacing) / (minCardWidth + spacing)).toInt().coerceAtLeast(1)
}

private enum class ScreenRoute {
    HOME,
    SETTINGS,
    SETTINGS_MESSAGES,
    DEVICE_ACCESS,
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ArmadaScreen(
    state: ArmadaUiState,
    notificationsGranted: Boolean,
    batteryOptIgnored: Boolean,
    notificationAccessGranted: Boolean = false,
    smsPermissionsGranted: Boolean = false,
    onRefresh: () -> Unit,
    onConnectByAddress: (String) -> Unit,
    onApprovePair: (String) -> Unit,
    onRejectPair: (String) -> Unit,
    onRequestPair: (String) -> Unit,
    onUnpair: (String) -> Unit,
    onSendFiles: (String) -> Unit,
    onSendMessage: (String, String) -> Unit = { _, _ -> },
    onCancelTransfer: (String) -> Unit,
    onClearError: () -> Unit,
    onRequestNotifications: () -> Unit,
    onRequestBatteryOpt: () -> Unit,
    initialMessagesDeviceId: String? = null,
    onConsumeInitialMessagesDeviceId: () -> Unit = {},
    sharedFileCount: Int = 0,
    sharedText: String? = null,
    sharedLink: SharedLink? = null,
    onlinePairedPeers: List<PeerSnapshot> = emptyList(),
    onShareToDevice: (String) -> Unit = {},
    onDismissShare: () -> Unit = {},
    onShareTextToDevice: (String) -> Unit = {},
    onDismissSharedText: () -> Unit = {},
    onShareLinkToDevice: (String) -> Unit = {},
    onSendSharedLinkAsText: () -> Unit = {},
    onDismissSharedLink: () -> Unit = {},
    onUpdateDeviceName: (String) -> Unit = {},
    onSetMessageStorageMode: (MessageStorageMode) -> Unit = {},
    onSetNotifyMessages: (Boolean) -> Unit = {},
    onSetShowMessagePreview: (Boolean) -> Unit = {},
    onSetNotifyTransfers: (Boolean) -> Unit = {},
    onSetMirrorSmsNotifications: (Boolean) -> Unit = {},
    onSetEnableTailscale: (Boolean) -> Unit = {},
    onSetAllowPeerRelay: (Boolean) -> Unit = {},
    onUpdatePeerAccessConfig: (String, PeerAccessConfig) -> Unit = { _, _ -> },
    onConnectPeerViaRoute: (String, String?) -> Unit = { _, _ -> },
    onOpenNotificationAccessSettings: () -> Unit = {},
    onRequestSmsPermissions: () -> Unit = {},
    onSetDownloadLocation: (DownloadLocation) -> Unit = {},
    onPickCustomDownloadFolder: () -> Unit = {},
    onClearMessages: () -> Unit = {},
) {
    var route by rememberSaveable { mutableStateOf(ScreenRoute.HOME) }
    var accessDeviceId by rememberSaveable { mutableStateOf<String?>(null) }
    var accessReturnRoute by rememberSaveable { mutableStateOf(ScreenRoute.HOME) }
    var showConnectDialog by remember { mutableStateOf(false) }
    var showInfoDialog by remember { mutableStateOf(false) }
    var unpairTarget by remember { mutableStateOf<PeerSnapshot?>(null) }
    var messagesDeviceId by remember { mutableStateOf<String?>(null) }
    var hideNotifBanner by remember { mutableStateOf(false) }
    var hideBatteryBanner by remember { mutableStateOf(false) }

    BackHandler(enabled = route != ScreenRoute.HOME) {
        route = when (route) {
            ScreenRoute.SETTINGS_MESSAGES -> ScreenRoute.SETTINGS
            ScreenRoute.DEVICE_ACCESS -> accessReturnRoute
            ScreenRoute.SETTINGS -> ScreenRoute.HOME
            ScreenRoute.HOME -> ScreenRoute.HOME
        }
    }

    val context = LocalContext.current
    val coroutineScope = rememberCoroutineScope()
    val snackbarHostState = remember { SnackbarHostState() }
    val showShareSheet = sharedFileCount > 0

    val copyToClipboard: (String) -> Unit = { text ->
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        cm?.setPrimaryClip(ClipData.newPlainText("Armada snippet", text))
        coroutineScope.launch {
            snackbarHostState.showSnackbar("Copied to clipboard")
        }
    }
    val readFromClipboard: () -> String? = {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        cm?.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString()
    }

    LaunchedEffect(initialMessagesDeviceId) {
        if (initialMessagesDeviceId != null) {
            route = ScreenRoute.HOME
            messagesDeviceId = initialMessagesDeviceId
            onConsumeInitialMessagesDeviceId()
        }
    }

    LaunchedEffect(state.lastError) {
        val error = state.lastError ?: return@LaunchedEffect
        val result = snackbarHostState.showSnackbar(
            message = error,
            actionLabel = "Dismiss",
            withDismissAction = true,
        )
        if (result == SnackbarResult.ActionPerformed || result == SnackbarResult.Dismissed) {
            onClearError()
        }
    }

    when (route) {
        ScreenRoute.SETTINGS -> {
            SettingsScreen(
                state = state,
                notificationsGranted = notificationsGranted,
                batteryOptIgnored = batteryOptIgnored,
                notificationAccessGranted = notificationAccessGranted,
                smsPermissionsGranted = smsPermissionsGranted,
                snackbarHostState = snackbarHostState,
                onBack = { route = ScreenRoute.HOME },
                onOpenMessagesSettings = { route = ScreenRoute.SETTINGS_MESSAGES },
                onUpdateDeviceName = onUpdateDeviceName,
                onSetNotifyTransfers = onSetNotifyTransfers,
                onSetMirrorSmsNotifications = onSetMirrorSmsNotifications,
                onSetEnableTailscale = onSetEnableTailscale,
                onSetAllowPeerRelay = onSetAllowPeerRelay,
                onOpenDeviceAccess = { devId ->
                    accessDeviceId = devId
                    accessReturnRoute = ScreenRoute.SETTINGS
                    route = ScreenRoute.DEVICE_ACCESS
                },
                onOpenNotificationAccessSettings = onOpenNotificationAccessSettings,
                onRequestSmsPermissions = onRequestSmsPermissions,
                onSetDownloadLocation = onSetDownloadLocation,
                onPickCustomDownloadFolder = onPickCustomDownloadFolder,
                onRequestNotifications = onRequestNotifications,
                onRequestBatteryOpt = onRequestBatteryOpt,
            )
            return
        }
        ScreenRoute.SETTINGS_MESSAGES -> {
            MessagesSettingsScreen(
                state = state,
                snackbarHostState = snackbarHostState,
                onBack = { route = ScreenRoute.SETTINGS },
                onSelectStorageMode = onSetMessageStorageMode,
                onClearMessages = onClearMessages,
                onSetNotifyMessages = onSetNotifyMessages,
                onSetShowMessagePreview = onSetShowMessagePreview,
            )
            return
        }
        ScreenRoute.DEVICE_ACCESS -> {
            val targetPeer = accessDeviceId?.let { id ->
                state.peers.firstOrNull { it.deviceId == id && it.paired }
            }
            if (targetPeer != null) {
                DeviceAccessScreen(
                    peer = targetPeer,
                    allPeers = state.peers,
                    snackbarHostState = snackbarHostState,
                    onBack = { route = accessReturnRoute },
                    onUpdateAccessConfig = { cfg -> onUpdatePeerAccessConfig(targetPeer.deviceId, cfg) },
                    onConnectViaRoute = { routeId -> onConnectPeerViaRoute(targetPeer.deviceId, routeId) },
                )
                return
            } else {
                route = ScreenRoute.HOME
            }
        }
        ScreenRoute.HOME -> Unit
    }

    val peerNames = remember(state.peers) { state.peers.associate { it.deviceId to it.deviceName } }

    val paired = remember(state.peers) { state.peers.filter { it.paired } }
    val nearby = remember(state.peers) { state.peers.filter { !it.paired } }
    val recentMessages = remember(state.messages) { state.messages.takeLast(3).asReversed() }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Armada") },
                actions = {
                    IconButton(onClick = onRefresh) {
                        Icon(Icons.Default.Refresh, contentDescription = "Discover devices")
                    }
                    IconButton(onClick = { showConnectDialog = true }) {
                        Icon(Icons.Default.Link, contentDescription = "Connect by IP")
                    }
                    IconButton(onClick = { showInfoDialog = true }) {
                        Icon(Icons.Default.Info, contentDescription = "Device info")
                    }
                    IconButton(onClick = { route = ScreenRoute.SETTINGS }) {
                        Icon(Icons.Default.Settings, contentDescription = "Settings")
                    }
                },
            )
        },
        snackbarHost = {
            SnackbarHost(snackbarHostState) { data ->
                Snackbar(
                    snackbarData = data,
                    actionOnNewLine = false,
                )
            }
        },
    ) { padding ->
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
        ) {
            val pairedColumns = pairedDeviceGridColumns(maxWidth)
            val pairedRows = remember(paired, pairedColumns) {
                if (pairedColumns > 1) paired.chunked(pairedColumns) else emptyList()
            }

            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(HOME_HORIZONTAL_PADDING),
                verticalArrangement = Arrangement.spacedBy(PAIRED_GRID_SPACING),
            ) {
                if (!notificationsGranted && !hideNotifBanner) {
                    item(key = "notif_banner") {
                        BannerCard(
                            title = "Notifications disabled",
                            body = "Pairing and transfer alerts need notification permission.",
                            actionLabel = "Grant Permission",
                            onAction = onRequestNotifications,
                            onDismiss = { hideNotifBanner = true },
                        )
                    }
                }
                if (!batteryOptIgnored && !hideBatteryBanner) {
                    item(key = "battery_banner") {
                        BannerCard(
                            title = "Battery optimization",
                            body = "Allow unrestricted background work so Armada stays connected.",
                            actionLabel = "Allow",
                            onAction = onRequestBatteryOpt,
                            onDismiss = { hideBatteryBanner = true },
                            subtle = true,
                        )
                    }
                }

                if (state.pendingPairRequests.isNotEmpty()) {
                    item(key = "pending_header") {
                        SectionHeader("Pending Pairing")
                    }
                    items(state.pendingPairRequests, key = { "pending-${it.deviceId}" }) { pending ->
                        PendingPairCard(
                            pending = pending,
                            onApprove = { onApprovePair(pending.deviceId) },
                            onReject = { onRejectPair(pending.deviceId) },
                        )
                    }
                }

                item(key = "paired_header") {
                    SectionHeader("Paired Devices")
                }
                if (paired.isEmpty()) {
                    item(key = "paired_empty") {
                        EmptyHint("No paired devices yet")
                    }
                } else if (pairedColumns == 1) {
                    items(paired, key = { "paired-${it.deviceId}" }) { peer ->
                        PairedDeviceCard(
                            peer = peer,
                            peerNames = peerNames,
                            onSendFiles = { onSendFiles(peer.deviceId) },
                            onOpenMessages = { messagesDeviceId = peer.deviceId },
                            onOpenAccess = {
                                accessDeviceId = peer.deviceId
                                accessReturnRoute = ScreenRoute.HOME
                                route = ScreenRoute.DEVICE_ACCESS
                            },
                            onUnpair = { unpairTarget = peer },
                        )
                    }
                } else {
                    items(
                        items = pairedRows,
                        key = { row -> "paired-row-${row.first().deviceId}" },
                    ) { rowPeers ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(IntrinsicSize.Max),
                            horizontalArrangement = Arrangement.spacedBy(PAIRED_GRID_SPACING),
                        ) {
                            rowPeers.forEach { peer ->
                                PairedDeviceCard(
                                    peer = peer,
                                    peerNames = peerNames,
                                    onSendFiles = { onSendFiles(peer.deviceId) },
                                    onOpenMessages = { messagesDeviceId = peer.deviceId },
                                    onOpenAccess = {
                                        accessDeviceId = peer.deviceId
                                        accessReturnRoute = ScreenRoute.HOME
                                        route = ScreenRoute.DEVICE_ACCESS
                                    },
                                    onUnpair = { unpairTarget = peer },
                                    modifier = Modifier
                                        .weight(1f)
                                        .fillMaxHeight(),
                                )
                            }
                            repeat(pairedColumns - rowPeers.size) {
                                Spacer(modifier = Modifier.weight(1f))
                            }
                        }
                    }
                }

                if (recentMessages.isNotEmpty()) {
                    item(key = "recent_messages_header") {
                        SectionHeader("Recent Messages")
                    }
                    items(recentMessages, key = { "msg-${it.id}" }) { msg ->
                        val peerName = state.peers.firstOrNull { it.deviceId == msg.deviceId }?.deviceName
                            ?: msg.deviceId
                        RecentMessageCard(
                            message = msg,
                            peerName = peerName,
                            onOpen = { messagesDeviceId = msg.deviceId },
                            onCopy = { copyToClipboard(msg.text) },
                        )
                    }
                }

                item(key = "nearby_header") {
                    SectionHeader("Nearby Devices")
                }
                if (nearby.isEmpty()) {
                    item(key = "nearby_empty") {
                        EmptyHint("No nearby unpaired devices")
                    }
                } else {
                    items(nearby, key = { "nearby-${it.deviceId}" }) { peer ->
                        NearbyDeviceCard(
                            peer = peer,
                            onPair = { onRequestPair(peer.deviceId) },
                        )
                    }
                }

                item(key = "transfers_header") {
                    SectionHeader("Transfers")
                }
                if (state.transfers.isEmpty()) {
                    item(key = "transfers_empty") {
                        EmptyHint("No transfers yet")
                    }
                } else {
                    items(state.transfers, key = { "xfer-${it.transferId}" }) { transfer ->
                        TransferCard(
                            transfer = transfer,
                            onCancel = { onCancelTransfer(transfer.transferId) },
                        )
                    }
                }
            }
        }
    }

    if (showConnectDialog) {
        ConnectByIpDialog(
            onDismiss = { showConnectDialog = false },
            onConnect = { addr ->
                showConnectDialog = false
                onConnectByAddress(addr)
            },
        )
    }

    if (showInfoDialog) {
        DeviceInfoDialog(
            localInfo = state.localInfo,
            battery = state.localBattery,
            onDismiss = { showInfoDialog = false },
        )
    }

    unpairTarget?.let { peer ->
        AlertDialog(
            onDismissRequest = { unpairTarget = null },
            title = { Text("Unpair device?") },
            text = {
                Text("Remove pairing with ${peer.deviceName}? You can pair again later.")
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        onUnpair(peer.deviceId)
                        unpairTarget = null
                    },
                ) { Text("Unpair") }
            },
            dismissButton = {
                TextButton(onClick = { unpairTarget = null }) { Text("Cancel") }
            },
        )
    }

    if (showShareSheet) {
        ShareToDeviceSheet(
            fileCount = sharedFileCount,
            peers = onlinePairedPeers,
            onSelect = onShareToDevice,
            onDismiss = onDismissShare,
        )
    }

    if (sharedText != null) {
        ShareTextToDeviceSheet(
            text = sharedText,
            peers = onlinePairedPeers,
            onSelect = onShareTextToDevice,
            onDismiss = onDismissSharedText,
        )
    }

    if (sharedLink != null) {
        ShareLinkToDeviceSheet(
            link = sharedLink,
            peers = onlinePairedPeers,
            onSelect = onShareLinkToDevice,
            onRefresh = onRefresh,
            onSendAsText = onSendSharedLinkAsText,
            onDismiss = onDismissSharedLink,
        )
    }

    messagesDeviceId?.let { devId ->
        val peer = state.peers.firstOrNull { it.deviceId == devId }
        val peerMessages = remember(state.messages, devId) {
            state.messages.filter { it.deviceId == devId }
        }
        MessagesSheet(
            peerName = peer?.deviceName ?: devId,
            peerType = peer?.deviceType ?: DeviceType.LINUX,
            peerFormFactor = peer?.formFactor,
            peerState = peer?.state ?: ConnectionState.DISCONNECTED,
            messages = peerMessages,
            onSend = { text -> onSendMessage(devId, text) },
            onCopy = copyToClipboard,
            onPasteFromClipboard = {
                val clip = readFromClipboard()
                if (clip.isNullOrEmpty()) {
                    coroutineScope.launch {
                        snackbarHostState.showSnackbar("Clipboard has no text")
                    }
                    null
                } else {
                    clip
                }
            },
            onDismiss = { messagesDeviceId = null },
        )
    }
}

@Composable
private fun SectionHeader(title: String) {
    Text(
        text = title,
        style = MaterialTheme.typography.titleMedium,
        fontWeight = FontWeight.SemiBold,
        modifier = Modifier.padding(top = 4.dp),
    )
}

@Composable
private fun EmptyHint(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(vertical = 4.dp),
    )
}

@Composable
private fun BannerCard(
    title: String,
    body: String,
    actionLabel: String,
    onAction: () -> Unit,
    onDismiss: () -> Unit,
    subtle: Boolean = false,
) {
    val colors = if (subtle) {
        CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
        )
    } else {
        CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.secondaryContainer,
        )
    }
    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = colors,
        shape = RoundedCornerShape(12.dp),
    ) {
        Column(modifier = Modifier.padding(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier.weight(1f),
                )
                IconButton(
                    onClick = onDismiss,
                    modifier = Modifier.size(32.dp),
                ) {
                    Icon(
                        Icons.Default.Close,
                        contentDescription = "Dismiss",
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
            Text(
                text = body,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Spacer(Modifier.height(8.dp))
            Button(onClick = onAction) { Text(actionLabel) }
        }
    }
}

@Composable
private fun PendingPairCard(
    pending: PendingPairInfo,
    onApprove: () -> Unit,
    onReject: () -> Unit,
) {
    Card(
        modifier = Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.tertiaryContainer,
        ),
        shape = RoundedCornerShape(12.dp),
    ) {
        Column(modifier = Modifier.padding(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                DeviceTypeIcon(pending.deviceType, pending.formFactor)
                Spacer(Modifier.width(8.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = pending.deviceName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "Incoming pairing request",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onTertiaryContainer.copy(alpha = 0.8f),
                    )
                }
            }
            Spacer(Modifier.height(12.dp))
            Text(
                text = "Verification code",
                style = MaterialTheme.typography.labelMedium,
            )
            Text(
                text = pending.verificationCode,
                style = MaterialTheme.typography.headlineMedium,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.Bold,
                modifier = Modifier.padding(vertical = 4.dp),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = onApprove, modifier = Modifier.weight(1f)) {
                    Text("Approve")
                }
                OutlinedButton(onClick = onReject, modifier = Modifier.weight(1f)) {
                    Text("Reject")
                }
            }
        }
    }
}

@Composable
private fun PairedDeviceCard(
    peer: PeerSnapshot,
    peerNames: Map<String, String>,
    onSendFiles: () -> Unit,
    onOpenMessages: () -> Unit,
    onOpenAccess: () -> Unit,
    onUnpair: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val online = peer.state == ConnectionState.CONNECTED_AUTHENTICATED
    Card(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(16.dp),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                DeviceTypeIcon(peer.deviceType, peer.formFactor)
                Spacer(Modifier.width(8.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = peer.deviceName,
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (online) {
                        val routeLabel = when (peer.activeTransport) {
                            ConnectionTransport.TAILSCALE -> "Via Tailscale"
                            ConnectionTransport.RELAY -> {
                                val via = peer.activeRelayDeviceId?.let { peerNames[it] ?: it } ?: "paired device"
                                "Via $via"
                            }
                            else -> null
                        }
                        if (routeLabel != null) {
                            Text(
                                text = routeLabel,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.primary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    peer.battery?.takeIf { it.isPresent }?.let { bat ->
                        BatteryRow(bat)
                    }
                }
                Spacer(Modifier.width(8.dp))
                StatusPill(peer.state)
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Button(
                    onClick = onSendFiles,
                    enabled = online,
                    modifier = Modifier.weight(1f),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                ) {
                    Icon(
                        Icons.AutoMirrored.Filled.Send,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                    )
                    Spacer(Modifier.width(6.dp))
                    Text("Files", maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                FilledTonalButton(
                    onClick = onOpenMessages,
                    modifier = Modifier.weight(1f),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                ) {
                    Icon(
                        Icons.Default.Sms,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                    )
                    Spacer(Modifier.width(6.dp))
                    Text("Messages", maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                IconButton(onClick = onOpenAccess) {
                    Icon(
                        Icons.Default.Tune,
                        contentDescription = "Access methods",
                    )
                }
                IconButton(onClick = onUnpair) {
                    Icon(
                        Icons.Default.DeleteOutline,
                        contentDescription = "Unpair",
                    )
                }
            }
        }
    }
}

@Composable
private fun RecentMessageCard(
    message: MessageRecord,
    peerName: String,
    onOpen: () -> Unit,
    onCopy: () -> Unit,
) {
    val directionLabel = if (message.direction == MessageDirection.INCOMING) {
        "From $peerName"
    } else {
        "To $peerName"
    }
    Card(
        onClick = onOpen,
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = "$directionLabel • ${formatTimestampHhmm(message.timestampMs)}",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    text = message.text.replace('\n', ' '),
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            IconButton(onClick = onCopy) {
                Icon(
                    Icons.Default.ContentCopy,
                    contentDescription = "Copy snippet",
                    modifier = Modifier.size(18.dp),
                )
            }
        }
    }
}

@Composable
private fun NearbyDeviceCard(
    peer: PeerSnapshot,
    onPair: () -> Unit,
) {
    val outgoingPending = peer.pendingPairing?.takeIf { !it.incoming }
    Card(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
    ) {
        Column(modifier = Modifier.padding(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                DeviceTypeIcon(peer.deviceType, peer.formFactor)
                Spacer(Modifier.width(8.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = peer.deviceName,
                        style = MaterialTheme.typography.titleMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    val addrHp = peer.discoveredAddrs.firstOrNull()
                        ?: peer.knownAddresses.firstOrNull()
                    if (addrHp != null) {
                        val addrText = if (isTailscaleHost(addrHp.host)) {
                            "Tailscale • $addrHp"
                        } else {
                            addrHp.toString()
                        }
                        Text(
                            text = addrText,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
            Spacer(Modifier.height(12.dp))
            if (outgoingPending != null) {
                Text(
                    text = "Waiting for approval",
                    style = MaterialTheme.typography.labelMedium,
                )
                Text(
                    text = outgoingPending.verificationCode,
                    style = MaterialTheme.typography.headlineSmall,
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.Bold,
                )
            } else {
                Button(onClick = onPair) { Text("Pair") }
            }
        }
    }
}

@Composable
private fun TransferCard(
    transfer: TransferSnapshot,
    onCancel: () -> Unit,
) {
    val cancellable = transfer.status == TransferStatus.OFFERED ||
        transfer.status == TransferStatus.IN_PROGRESS
    val progress = if (transfer.totalBytes > 0L) {
        (transfer.bytesTransferred.toFloat() / transfer.totalBytes.toFloat()).coerceIn(0f, 1f)
    } else {
        0f
    }
    val summary = when {
        transfer.items.size == 1 -> transfer.items.first().name
        else -> "${transfer.items.size} files"
    }

    Card(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
    ) {
        Column(modifier = Modifier.padding(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    imageVector = if (transfer.direction == TransferDirection.OUTGOING) {
                        Icons.Default.Upload
                    } else {
                        Icons.Default.Download
                    },
                    contentDescription = transfer.direction.name,
                )
                Spacer(Modifier.width(8.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = summary,
                        style = MaterialTheme.typography.titleSmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = transferStatusLabel(transfer.status),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (cancellable) {
                    IconButton(onClick = onCancel) {
                        Icon(Icons.Default.Cancel, contentDescription = "Cancel transfer")
                    }
                }
            }
            Spacer(Modifier.height(8.dp))
            LinearProgressIndicator(
                progress = { progress },
                modifier = Modifier.fillMaxWidth(),
            )
            Spacer(Modifier.height(4.dp))
            Text(
                text = "${formatBytes(transfer.bytesTransferred)} / ${formatBytes(transfer.totalBytes)}",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            transfer.error?.let { err ->
                Text(
                    text = err,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun StatusPill(state: ConnectionState) {
    val (label, container, content) = when (state) {
        ConnectionState.CONNECTED_AUTHENTICATED -> Triple(
            "Online",
            MaterialTheme.colorScheme.primaryContainer,
            MaterialTheme.colorScheme.onPrimaryContainer,
        )
        ConnectionState.CONNECTING -> Triple(
            "Connecting",
            MaterialTheme.colorScheme.secondaryContainer,
            MaterialTheme.colorScheme.onSecondaryContainer,
        )
        ConnectionState.RECONNECTING -> Triple(
            "Reconnecting",
            MaterialTheme.colorScheme.tertiaryContainer,
            MaterialTheme.colorScheme.onTertiaryContainer,
        )
        ConnectionState.DISCONNECTED,
        ConnectionState.CONNECTED_UNPAIRED,
        -> Triple(
            "Offline",
            MaterialTheme.colorScheme.surfaceVariant,
            MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    AssistChip(
        onClick = {},
        enabled = false,
        label = { Text(label, style = MaterialTheme.typography.labelSmall) },
        colors = AssistChipDefaults.assistChipColors(
            disabledContainerColor = container,
            disabledLabelColor = content,
        ),
    )
}

@Composable
private fun BatteryRow(battery: BatteryState) {
    val level = battery.level
    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(
            imageVector = if (battery.isCharging) {
                Icons.Default.BatteryChargingFull
            } else {
                Icons.Default.BatteryFull
            },
            contentDescription = null,
            modifier = Modifier.size(16.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(Modifier.width(4.dp))
        Text(
            text = if (level != null) "$level%" else "Battery",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun DeviceTypeIcon(type: DeviceType, formFactor: FormFactor? = null) {
    Icon(
        imageVector = deviceTypeIcon(type, formFactor),
        contentDescription = formFactor?.wireName ?: type.name,
        modifier = Modifier.size(28.dp),
    )
}

private fun deviceTypeIcon(type: DeviceType, formFactor: FormFactor? = null): ImageVector =
    when (formFactor?.normalizedOrNull()) {
        FormFactor.TABLET -> Icons.Default.TabletAndroid
        FormFactor.PHONE -> Icons.Default.Smartphone
        FormFactor.LAPTOP -> Icons.Default.Laptop
        FormFactor.DESKTOP -> Icons.Default.Computer
        FormFactor.UNKNOWN, null -> when (type) {
            DeviceType.LINUX -> Icons.Default.Computer
            DeviceType.ANDROID -> Icons.Default.Smartphone
        }
    }

@Composable
private fun ConnectByIpDialog(
    onDismiss: () -> Unit,
    onConnect: (String) -> Unit,
) {
    var address by remember { mutableStateOf("") }
    val submit = {
        val trimmed = address.trim()
        if (trimmed.isNotEmpty()) onConnect(trimmed)
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Connect by Address") },
        text = {
            OutlinedTextField(
                value = address,
                onValueChange = { address = it },
                label = { Text("Address") },
                placeholder = { Text("192.168.1.10:51716, 100.x.y.z, or hostname") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { submit() }),
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = {
            TextButton(
                onClick = submit,
                enabled = address.trim().isNotEmpty(),
            ) { Text("Connect") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("Cancel") }
        },
    )
}

@Composable
private fun DeviceInfoDialog(
    localInfo: LocalInfo?,
    battery: BatteryState,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("This device") },
        text = {
            SelectionContainer {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    InfoRow("Name", localInfo?.deviceName ?: "—")
                    InfoRow("Device ID", localInfo?.deviceId ?: "—")
                    InfoRow("TCP port", localInfo?.tcpPort?.toString() ?: "—")
                    val ts = localInfo?.tailscale
                    val tsText = when {
                        ts == null -> "—"
                        !ts.enabled -> "Disabled"
                        ts.available && !ts.selfIp.isNullOrBlank() -> "${ts.selfIp} (${ts.onlinePeerCount} peers)"
                        ts.available -> "Connected (${ts.onlinePeerCount} peers)"
                        else -> "Not active"
                    }
                    InfoRow("Tailscale", tsText)
                    val relayText = when {
                        localInfo == null -> "—"
                        !localInfo.allowPeerRelay -> "Disabled"
                        localInfo.activeRelayCount > 0 -> "Enabled (${localInfo.activeRelayCount} active)"
                        else -> "Enabled"
                    }
                    InfoRow("Peer Relay", relayText)
                    InfoRow("Certificate", localInfo?.certFingerprint ?: "—")
                    val batText = buildString {
                        if (battery.isPresent && battery.level != null) {
                            append("${battery.level}%")
                            if (battery.isCharging) append(" (charging)")
                        } else {
                            append("Unavailable")
                        }
                    }
                    InfoRow("Battery", batText)
                }
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) { Text("Close") }
        },
    )
}

@Composable
private fun ColumnScope.InfoRow(label: String, value: String) {
    Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    Text(
        text = value,
        style = MaterialTheme.typography.bodyMedium,
        fontFamily = if (label == "Device ID" || label == "Certificate") FontFamily.Monospace else FontFamily.Default,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ShareToDeviceSheet(
    fileCount: Int,
    peers: List<PeerSnapshot>,
    onSelect: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp)
                .padding(bottom = 24.dp),
        ) {
            Text(
                text = "Send Shared Files To…",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = if (fileCount == 1) "1 file ready to send" else "$fileCount files ready to send",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 4.dp, bottom = 12.dp),
            )
            HorizontalDivider()
            if (peers.isEmpty()) {
                Text(
                    text = "No paired online devices available.",
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.padding(vertical = 20.dp),
                )
            } else {
                peers.forEach { peer ->
                    SharePeerRow(peer = peer, onSelect = onSelect)
                }
            }
        }
    }
}

private fun transferStatusLabel(status: TransferStatus): String = when (status) {
    TransferStatus.OFFERED -> "Offered"
    TransferStatus.IN_PROGRESS -> "In progress"
    TransferStatus.COMPLETED -> "Completed"
    TransferStatus.CANCELLED -> "Cancelled"
    TransferStatus.FAILED -> "Failed"
}

private fun formatBytes(bytes: Long): String {
    val value = max(0L, bytes).toDouble()
    if (value < 1024.0) return "${value.toLong()} B"
    val units = arrayOf("KB", "MB", "GB", "TB")
    var size = value / 1024.0
    var unit = 0
    while (size >= 1024.0 && unit < units.lastIndex) {
        size /= 1024.0
        unit++
    }
    return String.format(Locale.US, "%.1f %s", size, units[unit])
}

private fun formatTimestampHhmm(timestampMs: Long): String {
    val fmt = SimpleDateFormat("HH:mm", Locale.getDefault())
    return fmt.format(Date(timestampMs))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MessagesSheet(
    peerName: String,
    peerType: DeviceType,
    peerFormFactor: FormFactor?,
    peerState: ConnectionState,
    messages: List<MessageRecord>,
    onSend: (String) -> Unit,
    onCopy: (String) -> Unit,
    onPasteFromClipboard: () -> String?,
    onDismiss: () -> Unit,
) {
    val online = peerState == ConnectionState.CONNECTED_AUTHENTICATED
    var draft by remember { mutableStateOf("") }
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val listState = rememberLazyListState()

    LaunchedEffect(messages.size) {
        if (messages.isNotEmpty()) {
            listState.animateScrollToItem(messages.lastIndex)
        }
    }

    val byteCount = remember(draft) { draft.toByteArray(Charsets.UTF_8).size }
    val canSend = online && draft.isNotBlank() && byteCount <= ProtocolConstants.MAX_TEXT_MESSAGE_BYTES

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp)
                .padding(bottom = 16.dp)
                .imePadding(),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                DeviceTypeIcon(peerType, peerFormFactor)
                Spacer(Modifier.width(8.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = peerName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = "Quick text snippets",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                StatusPill(peerState)
                IconButton(onClick = onDismiss) {
                    Icon(Icons.Default.Close, contentDescription = "Close")
                }
            }
            Spacer(Modifier.height(8.dp))
            HorizontalDivider()

            if (messages.isEmpty()) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 160.dp),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(
                        text = "No snippets yet. Send a short text snippet below.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                LazyColumn(
                    state = listState,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f, fill = false)
                        .heightIn(min = 160.dp, max = 380.dp),
                    contentPadding = PaddingValues(vertical = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    items(messages, key = { it.id }) { msg ->
                        val outgoing = msg.direction == MessageDirection.OUTGOING
                        val containerColor = if (outgoing) {
                            MaterialTheme.colorScheme.primaryContainer
                        } else {
                            MaterialTheme.colorScheme.surfaceVariant
                        }
                        val contentColor = if (outgoing) {
                            MaterialTheme.colorScheme.onPrimaryContainer
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        }
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = if (outgoing) Arrangement.End else Arrangement.Start,
                        ) {
                            Surface(
                                color = containerColor,
                                contentColor = contentColor,
                                shape = RoundedCornerShape(12.dp),
                                modifier = Modifier
                                    .fillMaxWidth(0.88f),
                            ) {
                                Column(
                                    modifier = Modifier.padding(
                                        start = 12.dp,
                                        end = 6.dp,
                                        top = 6.dp,
                                        bottom = 10.dp,
                                    ),
                                ) {
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Text(
                                            text = (if (outgoing) "Sent" else peerName) +
                                                " • " + formatTimestampHhmm(msg.timestampMs),
                                            style = MaterialTheme.typography.labelSmall,
                                            color = contentColor.copy(alpha = 0.75f),
                                            modifier = Modifier.weight(1f),
                                        )
                                        IconButton(
                                            onClick = { onCopy(msg.text) },
                                            modifier = Modifier.size(28.dp),
                                        ) {
                                            Icon(
                                                Icons.Default.ContentCopy,
                                                contentDescription = "Copy snippet",
                                                modifier = Modifier.size(16.dp),
                                            )
                                        }
                                    }
                                    SelectionContainer {
                                        Text(
                                            text = msg.text,
                                            style = MaterialTheme.typography.bodyMedium,
                                            modifier = Modifier.padding(end = 6.dp),
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }

            HorizontalDivider()
            Spacer(Modifier.height(8.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.Bottom,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                IconButton(
                    onClick = {
                        val pasted = onPasteFromClipboard()
                        if (!pasted.isNullOrEmpty()) {
                            draft = if (draft.isEmpty()) pasted else "$draft$pasted"
                        }
                    },
                ) {
                    Icon(
                        Icons.Default.ContentPaste,
                        contentDescription = "Paste from clipboard",
                    )
                }
                OutlinedTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    placeholder = {
                        Text(if (online) "Text snippet…" else "Device offline")
                    },
                    maxLines = 4,
                    isError = byteCount > ProtocolConstants.MAX_TEXT_MESSAGE_BYTES,
                    modifier = Modifier.weight(1f),
                )
                IconButton(
                    enabled = canSend,
                    onClick = {
                        val toSend = draft
                        draft = ""
                        onSend(toSend)
                    },
                ) {
                    Icon(
                        Icons.AutoMirrored.Filled.Send,
                        contentDescription = "Send snippet",
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ShareTextToDeviceSheet(
    text: String,
    peers: List<PeerSnapshot>,
    onSelect: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp)
                .padding(bottom = 24.dp),
        ) {
            Text(
                text = "Send Text Snippet To…",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
            )
            Card(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp, bottom = 12.dp),
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.surfaceVariant,
                ),
            ) {
                Text(
                    text = text,
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 4,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(12.dp),
                )
            }
            HorizontalDivider()
            if (peers.isEmpty()) {
                Text(
                    text = "No paired online devices available.",
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.padding(vertical = 20.dp),
                )
            } else {
                peers.forEach { peer ->
                    SharePeerRow(peer = peer, onSelect = onSelect)
                }
            }
        }
    }
}

@Composable
private fun SharePeerRow(
    peer: PeerSnapshot,
    onSelect: (String) -> Unit,
) {
    TextButton(
        onClick = { onSelect(peer.deviceId) },
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DeviceTypeIcon(peer.deviceType)
            Spacer(Modifier.width(12.dp))
            Text(
                text = peer.deviceName,
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.weight(1f),
            )
            StatusPill(peer.state)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ShareLinkToDeviceSheet(
    link: SharedLink,
    peers: List<PeerSnapshot>,
    onSelect: (String) -> Unit,
    onRefresh: () -> Unit,
    onSendAsText: () -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp)
                .padding(bottom = 24.dp),
        ) {
            Text(
                text = "Open Link On…",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = "Opens automatically in the device's default browser",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 4.dp),
            )
            Card(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 10.dp, bottom = 12.dp),
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.surfaceVariant,
                ),
            ) {
                Row(
                    modifier = Modifier.padding(12.dp),
                    verticalAlignment = Alignment.Top,
                ) {
                    Icon(
                        imageVector = Icons.Default.OpenInBrowser,
                        contentDescription = null,
                        modifier = Modifier
                            .padding(top = 2.dp)
                            .size(20.dp),
                    )
                    Spacer(Modifier.width(10.dp))
                    Column(modifier = Modifier.weight(1f)) {
                        link.title?.let { title ->
                            Text(
                                text = title,
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(Modifier.height(2.dp))
                        }
                        Text(
                            text = link.url,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 3,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
            HorizontalDivider()
            if (peers.isEmpty()) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 16.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "No paired online devices available.",
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(onClick = onRefresh) {
                        Text("Refresh")
                    }
                }
            } else {
                peers.forEach { peer ->
                    SharePeerRow(peer = peer, onSelect = onSelect)
                }
            }
            HorizontalDivider()
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp),
                horizontalArrangement = Arrangement.End,
            ) {
                TextButton(onClick = onSendAsText) {
                    Text("Send as text snippet instead")
                }
            }
        }
    }
}
