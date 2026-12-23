package com.gammagamma.armada.ui

import android.net.Uri
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.BatterySaver
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Smartphone
import androidx.compose.material.icons.filled.Sms
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.VpnLock
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.gammagamma.armada.data.DownloadLocation
import com.gammagamma.armada.data.displayLabel
import com.gammagamma.armada.data.hasPersistedWritePermission
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.service.ArmadaUiState
import com.gammagamma.armada.store.EPHEMERAL_MAX_MESSAGES
import com.gammagamma.armada.store.MessageStorageMode
import com.gammagamma.armada.store.PERSISTENT_MAX_MESSAGES
import com.gammagamma.armada.tailscale.ConnectionTransport

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(
    state: ArmadaUiState,
    notificationsGranted: Boolean,
    batteryOptIgnored: Boolean,
    notificationAccessGranted: Boolean,
    smsPermissionsGranted: Boolean,
    snackbarHostState: SnackbarHostState,
    onBack: () -> Unit,
    onOpenMessagesSettings: () -> Unit,
    onUpdateDeviceName: (String) -> Unit,
    onSetNotifyTransfers: (Boolean) -> Unit,
    onSetMirrorSmsNotifications: (Boolean) -> Unit,
    onSetEnableTailscale: (Boolean) -> Unit = {},
    onSetAllowPeerRelay: (Boolean) -> Unit = {},
    onOpenDeviceAccess: (String) -> Unit = {},
    onOpenNotificationAccessSettings: () -> Unit,
    onRequestSmsPermissions: () -> Unit,
    onSetDownloadLocation: (DownloadLocation) -> Unit,
    onPickCustomDownloadFolder: () -> Unit,
    onRequestNotifications: () -> Unit,
    onRequestBatteryOpt: () -> Unit,
) {
    val context = LocalContext.current
    var showRenameDialog by remember { mutableStateOf(false) }
    var showDownloadLocationDialog by remember { mutableStateOf(false) }
    val downloadLoc = state.settings.downloadLocation
    val downloadAccessLost = remember(downloadLoc, context) {
        (downloadLoc as? DownloadLocation.CustomTree)?.let { custom ->
            !hasPersistedWritePermission(context, Uri.parse(custom.treeUriString))
        } ?: false
    }

    val storageSummary = when (state.settings.messageStorage) {
        MessageStorageMode.EPHEMERAL -> "Storage: Ephemeral"
        MessageStorageMode.DATABASE -> "Storage: Database"
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Settings") },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
        snackbarHost = { SnackbarHost(snackbarHostState) },
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentPadding = PaddingValues(vertical = 8.dp),
        ) {
            item(key = "sec_device") {
                SettingsSectionHeader("Device")
            }
            item(key = "device_name") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Smartphone, contentDescription = null)
                    },
                    supportingContent = { Text(state.settings.deviceName) },
                    modifier = Modifier.clickable { showRenameDialog = true },
                ) {
                    Text("Device Name")
                }
            }

            item(key = "div_1") { HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp)) }

            item(key = "sec_categories") {
                SettingsSectionHeader("Features")
            }
            item(key = "messages_subpage") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Sms, contentDescription = null)
                    },
                    supportingContent = { Text(storageSummary) },
                    trailingContent = {
                        Icon(
                            Icons.AutoMirrored.Filled.KeyboardArrowRight,
                            contentDescription = null,
                        )
                    },
                    modifier = Modifier.clickable(onClick = onOpenMessagesSettings),
                ) {
                    Text("Messages")
                }
            }

            item(key = "div_sms") { HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp)) }

            item(key = "sec_sms") {
                SettingsSectionHeader("SMS & RCS Mirroring")
            }
            item(key = "sms_mirror_switch") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Sms, contentDescription = null)
                    },
                    supportingContent = {
                        Text(
                            if (state.hasTelephonySms) {
                                "Forward incoming texts and reply from Linux"
                            } else {
                                "This device has no cellular radio; enable only if forwarding texts from another device"
                            },
                        )
                    },
                    trailingContent = {
                        Switch(
                            checked = state.settings.mirrorSmsNotifications,
                            onCheckedChange = onSetMirrorSmsNotifications,
                        )
                    },
                ) {
                    Text("Mirror SMS & RCS Notifications")
                }
            }
            if (state.hasTelephonySms || state.settings.mirrorSmsNotifications) {
                item(key = "sms_notif_access") {
                    ListItem(
                        leadingContent = {
                            Icon(Icons.Default.Notifications, contentDescription = null)
                        },
                        supportingContent = {
                            Text(
                                if (notificationAccessGranted) {
                                    "Granted (captures RCS, group chats & inline reply)"
                                } else {
                                    "Tap to enable in Android settings (needed for RCS & quick reply). On sideloaded APKs, allow restricted settings in App info first."
                                },
                            )
                        },
                        modifier = Modifier.clickable(onClick = onOpenNotificationAccessSettings),
                    ) {
                        Text("Notification Access")
                    }
                }
                item(key = "sms_perms") {
                    ListItem(
                        leadingContent = {
                            Icon(Icons.Default.Sms, contentDescription = null)
                        },
                        supportingContent = {
                            Text(
                                if (smsPermissionsGranted) {
                                    "Granted (full chat history, contact avatars & SMS fallback)"
                                } else {
                                    "Tap to grant SMS & Contacts permissions for history and fallback send"
                                },
                            )
                        },
                        modifier = Modifier.clickable(onClick = onRequestSmsPermissions),
                    ) {
                        Text("SMS & Contacts Access")
                    }
                }
            }

            item(key = "div_2") { HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp)) }

            item(key = "sec_networking") {
                SettingsSectionHeader("Networking")
            }
            item(key = "tailscale_switch") {
                val ts = state.localInfo?.tailscale
                val tsSummary = when {
                    !state.settings.enableTailscale -> "Disabled"
                    ts?.available == true && !ts.selfIp.isNullOrBlank() -> "Connected (${ts.selfIp})"
                    ts?.available == true -> "Connected"
                    else -> "Tailscale VPN not active"
                }
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.VpnLock, contentDescription = null)
                    },
                    supportingContent = { Text(tsSummary) },
                    trailingContent = {
                        Switch(
                            checked = state.settings.enableTailscale,
                            onCheckedChange = onSetEnableTailscale,
                        )
                    },
                ) {
                    Text("Tailscale Support")
                }
            }
            item(key = "peer_relay_switch") {
                val activeCount = state.localInfo?.activeRelayCount ?: 0
                val relaySummary = when {
                    !state.settings.allowPeerRelay -> "Disabled — other paired devices cannot relay through this device"
                    activeCount > 0 -> "Forward encrypted traffic between paired devices ($activeCount active)"
                    else -> "Forward end-to-end encrypted traffic between your paired devices"
                }
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Tune, contentDescription = null)
                    },
                    supportingContent = { Text(relaySummary) },
                    trailingContent = {
                        Switch(
                            checked = state.settings.allowPeerRelay,
                            onCheckedChange = onSetAllowPeerRelay,
                        )
                    },
                ) {
                    Text("Allow Peer Relay")
                }
            }
            val pairedPeers = state.peers.filter { it.paired }
            if (pairedPeers.isNotEmpty()) {
                val peerNames = state.peers.associate { it.deviceId to it.deviceName }
                item(key = "sec_device_access") {
                    SettingsSectionHeader("Device Access")
                }
                pairedPeers.forEach { peer ->
                    item(key = "access-${peer.deviceId}") {
                        val routeDesc = if (peer.state == ConnectionState.CONNECTED_AUTHENTICATED) {
                            when (peer.activeTransport) {
                                ConnectionTransport.LAN -> "Connected • Local network"
                                ConnectionTransport.TAILSCALE -> "Connected • Tailscale"
                                ConnectionTransport.RELAY -> {
                                    val via = peer.activeRelayDeviceId?.let { peerNames[it] ?: it } ?: "paired device"
                                    "Connected • Via $via"
                                }
                                null -> "Connected"
                            }
                        } else {
                            "Offline"
                        }
                        ListItem(
                            leadingContent = {
                                Icon(Icons.Default.Tune, contentDescription = null)
                            },
                            supportingContent = { Text(routeDesc) },
                            trailingContent = {
                                Icon(
                                    Icons.AutoMirrored.Filled.KeyboardArrowRight,
                                    contentDescription = null,
                                )
                            },
                            modifier = Modifier.clickable { onOpenDeviceAccess(peer.deviceId) },
                        ) {
                            Text(peer.deviceName)
                        }
                    }
                }
            }

            item(key = "div_networking") { HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp)) }

            item(key = "sec_transfers") {
                SettingsSectionHeader("Transfers & Notifications")
            }
            item(key = "transfer_notifs") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Notifications, contentDescription = null)
                    },
                    supportingContent = { Text("Show progress and completion alerts") },
                    trailingContent = {
                        Switch(
                            checked = state.settings.notifyTransfers,
                            onCheckedChange = onSetNotifyTransfers,
                        )
                    },
                ) {
                    Text("Transfer Notifications")
                }
            }
            item(key = "download_location") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Folder, contentDescription = null)
                    },
                    supportingContent = {
                        if (downloadAccessLost) {
                            Text(
                                text = "${downloadLoc.displayLabel()} (access lost — tap to re-select)",
                                color = MaterialTheme.colorScheme.error,
                            )
                        } else {
                            Text(downloadLoc.displayLabel())
                        }
                    },
                    modifier = Modifier.clickable { showDownloadLocationDialog = true },
                ) {
                    Text("Download Location")
                }
            }

            item(key = "div_3") { HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp)) }

            item(key = "sec_system") {
                SettingsSectionHeader("System")
            }
            item(key = "sys_notif_perm") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.Notifications, contentDescription = null)
                    },
                    supportingContent = {
                        Text(if (notificationsGranted) "Granted" else "Tap to grant notification access")
                    },
                    modifier = if (!notificationsGranted) {
                        Modifier.clickable(onClick = onRequestNotifications)
                    } else {
                        Modifier
                    },
                ) {
                    Text("Notification Permission")
                }
            }
            item(key = "sys_battery_opt") {
                ListItem(
                    leadingContent = {
                        Icon(Icons.Default.BatterySaver, contentDescription = null)
                    },
                    supportingContent = {
                        Text(
                            if (batteryOptIgnored) {
                                "Unrestricted background activity allowed"
                            } else {
                                "Optimized (tap to allow unrestricted)"
                            },
                        )
                    },
                    modifier = if (!batteryOptIgnored) {
                        Modifier.clickable(onClick = onRequestBatteryOpt)
                    } else {
                        Modifier
                    },
                ) {
                    Text("Battery Optimization")
                }
            }
        }
    }

    if (showRenameDialog) {
        DeviceNameDialog(
            currentName = state.settings.deviceName,
            onDismiss = { showRenameDialog = false },
            onSave = { name ->
                showRenameDialog = false
                onUpdateDeviceName(name)
            },
        )
    }
    if (showDownloadLocationDialog) {
        DownloadLocationDialog(
            current = downloadLoc,
            accessLost = downloadAccessLost,
            onDismiss = { showDownloadLocationDialog = false },
            onSelectPreset = { loc ->
                showDownloadLocationDialog = false
                onSetDownloadLocation(loc)
            },
            onPickCustomFolder = {
                showDownloadLocationDialog = false
                onPickCustomDownloadFolder()
            },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MessagesSettingsScreen(
    state: ArmadaUiState,
    snackbarHostState: SnackbarHostState,
    onBack: () -> Unit,
    onSelectStorageMode: (MessageStorageMode) -> Unit,
    onClearMessages: () -> Unit,
    onSetNotifyMessages: (Boolean) -> Unit,
    onSetShowMessagePreview: (Boolean) -> Unit,
) {
    var showClearConfirm by remember { mutableStateOf(false) }
    val mode = state.settings.messageStorage
    val limit = if (mode == MessageStorageMode.DATABASE) {
        PERSISTENT_MAX_MESSAGES
    } else {
        EPHEMERAL_MAX_MESSAGES
    }
    val countLabel = if (mode == MessageStorageMode.DATABASE) {
        "${state.messages.size} / $limit stored"
    } else {
        "${state.messages.size} / $limit in memory"
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Messages") },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
        snackbarHost = { SnackbarHost(snackbarHostState) },
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentPadding = PaddingValues(vertical = 8.dp),
        ) {
            item(key = "sec_storage") {
                SettingsSectionHeader("Storage")
            }
            item(key = "storage_ephemeral") {
                RadioOptionRow(
                    title = "Ephemeral",
                    description = "In-memory only, up to 200 messages, cleared on restart",
                    selected = mode == MessageStorageMode.EPHEMERAL,
                    onClick = { onSelectStorageMode(MessageStorageMode.EPHEMERAL) },
                )
            }
            item(key = "storage_database") {
                RadioOptionRow(
                    title = "Database",
                    description = "Local database, keeps up to 1,000 messages",
                    selected = mode == MessageStorageMode.DATABASE,
                    onClick = { onSelectStorageMode(MessageStorageMode.DATABASE) },
                )
            }
            item(key = "stored_count") {
                ListItem(
                    supportingContent = { Text(countLabel) },
                ) {
                    Text("Stored Messages")
                }
            }
            item(key = "clear_history") {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                ) {
                    OutlinedButton(
                        onClick = { showClearConfirm = true },
                        enabled = state.messages.isNotEmpty(),
                    ) {
                        Icon(
                            Icons.Default.DeleteOutline,
                            contentDescription = null,
                        )
                        Spacer(Modifier.width(8.dp))
                        Text("Clear Message History")
                    }
                }
            }

            item(key = "div_msg_notif") { HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp)) }

            item(key = "sec_msg_notif") {
                SettingsSectionHeader("Notifications")
            }
            item(key = "msg_notif_enabled") {
                ListItem(
                    supportingContent = { Text("Notify when a text snippet arrives in the background") },
                    trailingContent = {
                        Switch(
                            checked = state.settings.notifyMessages,
                            onCheckedChange = onSetNotifyMessages,
                        )
                    },
                ) {
                    Text("Message Notifications")
                }
            }
            item(key = "msg_notif_preview") {
                ListItem(
                    supportingContent = { Text("Include snippet text in notifications") },
                    trailingContent = {
                        Switch(
                            checked = state.settings.showMessagePreview,
                            enabled = state.settings.notifyMessages,
                            onCheckedChange = onSetShowMessagePreview,
                        )
                    },
                ) {
                    Text("Show Message Preview")
                }
            }
        }
    }

    if (showClearConfirm) {
        AlertDialog(
            onDismissRequest = { showClearConfirm = false },
            title = { Text("Clear message history?") },
            text = {
                Text("This removes all saved snippets from the active message store.")
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        showClearConfirm = false
                        onClearMessages()
                    },
                ) { Text("Clear") }
            },
            dismissButton = {
                TextButton(onClick = { showClearConfirm = false }) { Text("Cancel") }
            },
        )
    }
}

@Composable
private fun SettingsSectionHeader(title: String) {
    Text(
        text = title,
        style = MaterialTheme.typography.labelLarge,
        fontWeight = FontWeight.SemiBold,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
    )
}

@Composable
private fun RadioOptionRow(
    title: String,
    description: String,
    selected: Boolean,
    onClick: () -> Unit,
    horizontalPadding: Dp = 16.dp,
    descriptionColor: Color = MaterialTheme.colorScheme.onSurfaceVariant,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(horizontal = horizontalPadding, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RadioButton(
            selected = selected,
            onClick = onClick,
        )
        Spacer(Modifier.width(12.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.bodyLarge,
            )
            Spacer(Modifier.height(2.dp))
            Text(
                text = description,
                style = MaterialTheme.typography.bodySmall,
                color = descriptionColor,
            )
        }
    }
}

@Composable
private fun DownloadLocationDialog(
    current: DownloadLocation,
    accessLost: Boolean,
    onDismiss: () -> Unit,
    onSelectPreset: (DownloadLocation) -> Unit,
    onPickCustomFolder: () -> Unit,
) {
    val customDesc = if (current is DownloadLocation.CustomTree) {
        if (accessLost) {
            "${current.displayLabel} (access lost) • Tap to re-select"
        } else {
            "${current.displayLabel} • Tap to change"
        }
    } else {
        "Choose another folder with the system picker"
    }
    val customDescColor = if (current is DownloadLocation.CustomTree && accessLost) {
        MaterialTheme.colorScheme.error
    } else {
        MaterialTheme.colorScheme.onSurfaceVariant
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Download Location") },
        text = {
            Column {
                RadioOptionRow(
                    title = "Downloads",
                    description = "Primary public Downloads folder",
                    selected = current == DownloadLocation.PrimaryDownloads,
                    onClick = { onSelectPreset(DownloadLocation.PrimaryDownloads) },
                    horizontalPadding = 0.dp,
                )
                RadioOptionRow(
                    title = "Downloads/Armada",
                    description = "Armada subfolder inside Downloads",
                    selected = current == DownloadLocation.DownloadsArmada,
                    onClick = { onSelectPreset(DownloadLocation.DownloadsArmada) },
                    horizontalPadding = 0.dp,
                )
                RadioOptionRow(
                    title = "Custom folder…",
                    description = customDesc,
                    selected = current is DownloadLocation.CustomTree,
                    onClick = onPickCustomFolder,
                    horizontalPadding = 0.dp,
                    descriptionColor = customDescColor,
                )
            }
        },
        confirmButton = {},
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("Cancel") }
        },
    )
}

@Composable
private fun DeviceNameDialog(
    currentName: String,
    onDismiss: () -> Unit,
    onSave: (String) -> Unit,
) {
    var draft by remember(currentName) { mutableStateOf(currentName) }
    val submit = {
        val trimmed = draft.trim()
        if (trimmed.isNotEmpty()) onSave(trimmed)
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Device Name") },
        text = {
            OutlinedTextField(
                value = draft,
                onValueChange = { draft = it },
                label = { Text("Name") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { submit() }),
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = {
            TextButton(
                onClick = submit,
                enabled = draft.trim().isNotEmpty(),
            ) { Text("Save") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("Cancel") }
        },
    )
}
