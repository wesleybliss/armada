package com.gammagamma.armada.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.gammagamma.armada.manager.PeerSnapshot
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.store.AUTO_LAN_ROUTE_ID
import com.gammagamma.armada.store.AUTO_TAILSCALE_ROUTE_ID
import com.gammagamma.armada.store.AccessMethod
import com.gammagamma.armada.store.AccessMethodKind
import com.gammagamma.armada.store.PeerAccessConfig
import com.gammagamma.armada.store.RELAY_ROUTE_PREFIX
import com.gammagamma.armada.tailscale.ConnectionTransport
import com.gammagamma.armada.tailscale.isTailscaleHost
import com.gammagamma.armada.tailscale.validateConnectTargetSyntax
import java.util.UUID

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DeviceAccessScreen(
    peer: PeerSnapshot,
    allPeers: List<PeerSnapshot>,
    snackbarHostState: SnackbarHostState,
    onBack: () -> Unit,
    onUpdateAccessConfig: (PeerAccessConfig) -> Unit,
    onConnectViaRoute: (String?) -> Unit,
) {
    var showAddDialog by remember { mutableStateOf(false) }
    val peerNames = remember(allPeers) { allPeers.associate { it.deviceId to it.deviceName } }
    val relayCandidates = remember(allPeers, peer.deviceId) {
        allPeers.filter { it.paired && it.deviceId != peer.deviceId }
    }
    val accessCfg = remember(peer) { peer.accessConfig() }
    val pref = accessCfg.preferredAccessMethodId
    val online = peer.state == ConnectionState.CONNECTED_AUTHENTICATED

    val activeDescription = if (online) {
        when (peer.activeTransport) {
            ConnectionTransport.LAN -> peer.activeAddress?.let { "Local network ($it)" } ?: "Local network"
            ConnectionTransport.TAILSCALE -> peer.activeAddress?.let { "Tailscale ($it)" } ?: "Tailscale"
            ConnectionTransport.RELAY -> {
                val via = peer.activeRelayDeviceId?.let { peerNames[it] ?: it } ?: "paired device"
                "Via $via"
            }
            null -> "Connected"
        }
    } else {
        when (peer.state) {
            ConnectionState.CONNECTING -> "Connecting…"
            ConnectionState.RECONNECTING -> "Reconnecting…"
            else -> "Offline"
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        text = "Access · ${peer.deviceName}",
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
                actions = {
                    IconButton(onClick = { onConnectViaRoute(null) }) {
                        Icon(Icons.Default.Refresh, contentDescription = "Reconnect")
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
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            item(key = "summary") {
                Card(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(14.dp),
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.5f),
                    ),
                ) {
                    Column(modifier = Modifier.padding(16.dp)) {
                        Text(
                            text = if (online) "Active route" else "Status",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(2.dp))
                        Text(
                            text = activeDescription,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = if (pref == null) {
                                "Default: Auto (Prefer LAN, then Tailscale, then Relay)"
                            } else {
                                "Pinned default route active (falls back if unreachable)"
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(10.dp))
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            OutlinedButton(
                                onClick = {
                                    onUpdateAccessConfig(accessCfg.copy(preferredAccessMethodId = null))
                                    onConnectViaRoute(null)
                                },
                                enabled = pref != null,
                            ) {
                                Text(if (pref == null) "Auto (Default)" else "Use Auto")
                            }
                            FilledTonalButton(onClick = { onConnectViaRoute(null) }) {
                                Text("Reconnect")
                            }
                        }
                    }
                }
            }

            item(key = "auto_header") {
                Text(
                    text = "Automatic Access",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = MaterialTheme.colorScheme.primary,
                )
            }

            item(key = "auto_card") {
                val lanAddr = (peer.discoveredAddrs + peer.knownAddresses)
                    .firstOrNull { !isTailscaleHost(it.host) }
                    ?.toString()
                    ?: "Discovered automatically on local network"
                val tsAddr = peer.tailscaleAddress?.toString() ?: "No Tailscale IP learned yet"

                Card(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(14.dp),
                ) {
                    Column {
                        AccessOptionRow(
                            title = "Local network",
                            subtitle = lanAddr,
                            isActive = online && peer.activeTransport == ConnectionTransport.LAN,
                            isDefault = pref == AUTO_LAN_ROUTE_ID,
                            showDefaultButton = true,
                            onSetDefault = {
                                onUpdateAccessConfig(accessCfg.copy(preferredAccessMethodId = AUTO_LAN_ROUTE_ID))
                                onConnectViaRoute(AUTO_LAN_ROUTE_ID)
                            },
                            checked = accessCfg.allowAutoLan,
                            onCheckedChange = { enabled ->
                                onUpdateAccessConfig(accessCfg.copy(allowAutoLan = enabled))
                            },
                        )
                        HorizontalDivider()
                        AccessOptionRow(
                            title = "Tailscale IP",
                            subtitle = tsAddr,
                            isActive = online && peer.activeTransport == ConnectionTransport.TAILSCALE,
                            isDefault = pref == AUTO_TAILSCALE_ROUTE_ID,
                            showDefaultButton = true,
                            onSetDefault = {
                                onUpdateAccessConfig(accessCfg.copy(preferredAccessMethodId = AUTO_TAILSCALE_ROUTE_ID))
                                onConnectViaRoute(AUTO_TAILSCALE_ROUTE_ID)
                            },
                            checked = accessCfg.allowAutoTailscale,
                            onCheckedChange = { enabled ->
                                onUpdateAccessConfig(accessCfg.copy(allowAutoTailscale = enabled))
                            },
                        )
                        HorizontalDivider()
                        AccessOptionRow(
                            title = "Automatic Relay",
                            subtitle = if (peer.availableRelayPeers.isEmpty()) {
                                "No online paired relay currently reaches this device"
                            } else {
                                "Allow connecting via another online paired device"
                            },
                            isActive = false,
                            isDefault = false,
                            showDefaultButton = false,
                            onSetDefault = {},
                            checked = accessCfg.allowAutoRelay,
                            onCheckedChange = { enabled ->
                                onUpdateAccessConfig(accessCfg.copy(allowAutoRelay = enabled))
                            },
                        )
                        peer.availableRelayPeers.forEach { rid ->
                            val rName = peerNames[rid] ?: rid
                            val routeId = "$RELAY_ROUTE_PREFIX$rid"
                            HorizontalDivider()
                            RelayOptionRow(
                                title = "Via $rName",
                                subtitle = "Available • End-to-end encrypted relay",
                                isActive = online &&
                                    peer.activeTransport == ConnectionTransport.RELAY &&
                                    peer.activeRelayDeviceId == rid,
                                isDefault = pref == routeId,
                                onConnect = { onConnectViaRoute(routeId) },
                                onSetDefault = {
                                    onUpdateAccessConfig(accessCfg.copy(preferredAccessMethodId = routeId))
                                    onConnectViaRoute(routeId)
                                },
                            )
                        }
                    }
                }
            }

            item(key = "saved_header") {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "Saved Access Methods",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.weight(1f),
                    )
                    FilledTonalButton(
                        onClick = { showAddDialog = true },
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Icon(Icons.Default.Add, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(4.dp))
                        Text("Add Method")
                    }
                }
            }

            item(key = "saved_card") {
                Card(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(14.dp),
                ) {
                    if (accessCfg.accessMethods.isEmpty()) {
                        Column(modifier = Modifier.padding(16.dp)) {
                            Text(
                                text = "No saved access methods",
                                style = MaterialTheme.typography.bodyLarge,
                            )
                            Text(
                                text = "Tap Add Method to save a LAN IP, Tailscale IP, custom hostname, or relay device.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    } else {
                        Column {
                            accessCfg.accessMethods.forEachIndexed { idx, method ->
                                if (idx > 0) HorizontalDivider()
                                val title = method.label?.takeIf { it.isNotBlank() } ?: accessKindLabel(method.kind)
                                val sub = when (method.kind) {
                                    AccessMethodKind.RELAY -> {
                                        val rid = method.relayDeviceId.orEmpty()
                                        val rName = peerNames[rid] ?: rid
                                        val status = if (peer.availableRelayPeers.contains(rid)) "Available" else "Unavailable"
                                        "Via $rName • $status"
                                    }
                                    else -> "${accessKindLabel(method.kind)} • ${method.address.orEmpty()}"
                                }
                                SavedAccessMethodRow(
                                    title = title,
                                    subtitle = sub,
                                    isActive = online && peer.activeAccessMethodId == method.id,
                                    isDefault = pref == method.id,
                                    enabled = method.enabled,
                                    onSetDefault = {
                                        onUpdateAccessConfig(accessCfg.copy(preferredAccessMethodId = method.id))
                                        onConnectViaRoute(method.id)
                                    },
                                    onToggle = { enabled ->
                                        val updated = accessCfg.accessMethods.map {
                                            if (it.id == method.id) it.copy(enabled = enabled) else it
                                        }
                                        val nextPref = if (!enabled && pref == method.id) null else pref
                                        onUpdateAccessConfig(
                                            accessCfg.copy(
                                                accessMethods = updated,
                                                preferredAccessMethodId = nextPref,
                                            ),
                                        )
                                    },
                                    onDelete = {
                                        val updated = accessCfg.accessMethods.filterNot { it.id == method.id }
                                        val nextPref = if (pref == method.id) null else pref
                                        onUpdateAccessConfig(
                                            accessCfg.copy(
                                                accessMethods = updated,
                                                preferredAccessMethodId = nextPref,
                                            ),
                                        )
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    if (showAddDialog) {
        AddAccessMethodDialog(
            relayCandidates = relayCandidates,
            onDismiss = { showAddDialog = false },
            onAdd = { method, setAsDefault ->
                showAddDialog = false
                val newPref = if (setAsDefault) method.id else accessCfg.preferredAccessMethodId
                onUpdateAccessConfig(
                    accessCfg.copy(
                        accessMethods = accessCfg.accessMethods + method,
                        preferredAccessMethodId = newPref,
                    ),
                )
                if (setAsDefault) {
                    onConnectViaRoute(method.id)
                }
            },
        )
    }
}

private fun accessKindLabel(kind: AccessMethodKind): String = when (kind) {
    AccessMethodKind.LAN -> "Local network"
    AccessMethodKind.TAILSCALE -> "Tailscale"
    AccessMethodKind.CUSTOM -> "Custom address"
    AccessMethodKind.RELAY -> "Relay"
}

@Composable
private fun AccessOptionRow(
    title: String,
    subtitle: String,
    isActive: Boolean,
    isDefault: Boolean,
    showDefaultButton: Boolean,
    onSetDefault: () -> Unit,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 12.dp, horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (isActive) {
            Box(
                modifier = Modifier
                    .width(4.dp)
                    .height(36.dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(MaterialTheme.colorScheme.primary),
            )
            Spacer(Modifier.width(10.dp))
        }
        Column(modifier = Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium)
                if (isActive) {
                    Spacer(Modifier.width(6.dp))
                    Text(
                        text = "Active",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.primary,
                    )
                }
            }
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (showDefaultButton) {
                Spacer(Modifier.height(6.dp))
                DefaultRouteChip(isDefault = isDefault, onClick = onSetDefault)
            }
        }
        Spacer(Modifier.width(8.dp))
        Switch(checked = checked, onCheckedChange = onCheckedChange)
    }
}

@Composable
private fun RelayOptionRow(
    title: String,
    subtitle: String,
    isActive: Boolean,
    isDefault: Boolean,
    onConnect: () -> Unit,
    onSetDefault: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 12.dp, horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (isActive) {
            Box(
                modifier = Modifier
                    .width(4.dp)
                    .height(36.dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(MaterialTheme.colorScheme.primary),
            )
            Spacer(Modifier.width(10.dp))
        }
        Column(modifier = Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium)
                if (isActive) {
                    Spacer(Modifier.width(6.dp))
                    Text(
                        text = "Active",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.primary,
                    )
                }
            }
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Spacer(Modifier.height(6.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton(
                    onClick = onConnect,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                ) {
                    Text("Connect")
                }
                DefaultRouteChip(isDefault = isDefault, onClick = onSetDefault)
            }
        }
    }
}

@Composable
private fun SavedAccessMethodRow(
    title: String,
    subtitle: String,
    isActive: Boolean,
    isDefault: Boolean,
    enabled: Boolean,
    onSetDefault: () -> Unit,
    onToggle: (Boolean) -> Unit,
    onDelete: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 12.dp, horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (isActive) {
            Box(
                modifier = Modifier
                    .width(4.dp)
                    .height(36.dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(MaterialTheme.colorScheme.primary),
            )
            Spacer(Modifier.width(10.dp))
        }
        Column(modifier = Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium)
                if (isActive) {
                    Spacer(Modifier.width(6.dp))
                    Text(
                        text = "Active",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.primary,
                    )
                }
            }
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (enabled) {
                Spacer(Modifier.height(6.dp))
                DefaultRouteChip(isDefault = isDefault, onClick = onSetDefault)
            }
        }
        Switch(checked = enabled, onCheckedChange = onToggle)
        IconButton(onClick = onDelete) {
            Icon(Icons.Default.DeleteOutline, contentDescription = "Remove method")
        }
    }
}

@Composable
private fun DefaultRouteChip(isDefault: Boolean, onClick: () -> Unit) {
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = if (isDefault) {
            MaterialTheme.colorScheme.primaryContainer
        } else {
            MaterialTheme.colorScheme.surfaceVariant
        },
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .clickable(enabled = !isDefault, onClick = onClick),
    ) {
        Text(
            text = if (isDefault) "Default" else "Set as default",
            style = MaterialTheme.typography.labelSmall,
            color = if (isDefault) {
                MaterialTheme.colorScheme.onPrimaryContainer
            } else {
                MaterialTheme.colorScheme.onSurfaceVariant
            },
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
        )
    }
}

@Composable
private fun AddAccessMethodDialog(
    relayCandidates: List<PeerSnapshot>,
    onDismiss: () -> Unit,
    onAdd: (AccessMethod, Boolean) -> Unit,
) {
    var selectedKind by remember { mutableStateOf(AccessMethodKind.LAN) }
    var address by remember { mutableStateOf("") }
    var label by remember { mutableStateOf("") }
    var selectedRelayId by remember(relayCandidates) {
        mutableStateOf(relayCandidates.firstOrNull()?.deviceId)
    }
    var setAsDefault by remember { mutableStateOf(false) }
    var errorText by remember { mutableStateOf<String?>(null) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Add Access Method") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    listOf(
                        AccessMethodKind.LAN to "LAN",
                        AccessMethodKind.TAILSCALE to "Tailscale",
                        AccessMethodKind.RELAY to "Relay",
                        AccessMethodKind.CUSTOM to "Custom",
                    ).forEach { (kind, chipLabel) ->
                        FilterChip(
                            selected = selectedKind == kind,
                            onClick = {
                                selectedKind = kind
                                errorText = null
                            },
                            label = { Text(chipLabel, maxLines = 1) },
                        )
                    }
                }

                if (selectedKind == AccessMethodKind.RELAY) {
                    if (relayCandidates.isEmpty()) {
                        Text(
                            text = "Pair another device first to route through it.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        Column {
                            relayCandidates.forEach { candidate ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clickable { selectedRelayId = candidate.deviceId }
                                        .padding(vertical = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    RadioButton(
                                        selected = selectedRelayId == candidate.deviceId,
                                        onClick = { selectedRelayId = candidate.deviceId },
                                    )
                                    Spacer(Modifier.width(6.dp))
                                    Text(candidate.deviceName, style = MaterialTheme.typography.bodyMedium)
                                }
                            }
                        }
                    }
                } else {
                    OutlinedTextField(
                        value = address,
                        onValueChange = {
                            address = it
                            errorText = null
                        },
                        label = { Text("Address (IP, IP:port, or hostname)") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }

                OutlinedTextField(
                    value = label,
                    onValueChange = { label = it },
                    label = { Text("Label (optional)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "Set as default",
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                    Switch(checked = setAsDefault, onCheckedChange = { setAsDefault = it })
                }

                errorText?.let { err ->
                    Text(
                        text = err,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            }
        },
        confirmButton = {
            Button(
                onClick = {
                    val cleanLabel = label.trim().takeIf { it.isNotEmpty() }
                    val newId = "m-${UUID.randomUUID().toString().take(8)}"
                    if (selectedKind == AccessMethodKind.RELAY) {
                        val rid = selectedRelayId
                        if (rid.isNullOrBlank()) {
                            errorText = "Select a paired relay device"
                            return@Button
                        }
                        onAdd(
                            AccessMethod(
                                id = newId,
                                kind = AccessMethodKind.RELAY,
                                label = cleanLabel,
                                address = null,
                                relayDeviceId = rid,
                                enabled = true,
                            ),
                            setAsDefault,
                        )
                    } else {
                        val trimmed = address.trim()
                        val valid = runCatching {
                            validateConnectTargetSyntax(trimmed, ProtocolConstants.DEFAULT_TCP_PORT)
                        }
                        if (valid.isFailure) {
                            errorText = valid.exceptionOrNull()?.message ?: "Invalid address"
                            return@Button
                        }
                        onAdd(
                            AccessMethod(
                                id = newId,
                                kind = selectedKind,
                                label = cleanLabel,
                                address = trimmed,
                                relayDeviceId = null,
                                enabled = true,
                            ),
                            setAsDefault,
                        )
                    }
                },
            ) {
                Text("Add")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("Cancel") }
        },
    )
}
