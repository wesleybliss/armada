package com.gammagamma.armada.service

import android.net.Uri
import com.gammagamma.armada.data.AndroidSettings
import com.gammagamma.armada.data.DownloadLocation
import com.gammagamma.armada.manager.LocalInfo
import com.gammagamma.armada.manager.MessageRecord
import com.gammagamma.armada.manager.PeerSnapshot
import com.gammagamma.armada.manager.PendingPairInfo
import com.gammagamma.armada.protocol.BatteryState
import com.gammagamma.armada.store.MessageStorageMode
import com.gammagamma.armada.store.PeerAccessConfig
import com.gammagamma.armada.transfer.TransferSnapshot
import kotlinx.coroutines.flow.StateFlow

data class ArmadaUiState(
    val serviceRunning: Boolean = false,
    val localInfo: LocalInfo? = null,
    val localBattery: BatteryState = BatteryState(),
    val peers: List<PeerSnapshot> = emptyList(),
    val pendingPairRequests: List<PendingPairInfo> = emptyList(),
    val transfers: List<TransferSnapshot> = emptyList(),
    val messages: List<MessageRecord> = emptyList(),
    val settings: AndroidSettings = AndroidSettings(),
    val hasTelephonySms: Boolean = true,
    val lastError: String? = null,
)

interface ArmadaController {
    val uiState: StateFlow<ArmadaUiState>
    fun triggerDiscovery()
    fun connectByAddress(address: String)
    fun requestPair(deviceId: String)
    fun requestPairByAddress(address: String)
    fun approvePair(deviceId: String)
    fun rejectPair(deviceId: String)
    fun unpairDevice(deviceId: String)
    fun sendFiles(deviceId: String, uris: List<Uri>)
    fun sendMessage(deviceId: String, text: String)
    fun shareUrl(deviceId: String, url: String, title: String? = null)
    fun cancelTransfer(transferId: String)
    fun updateDeviceName(name: String)
    fun setMessageStorageMode(mode: MessageStorageMode)
    fun setNotifyMessages(enabled: Boolean)
    fun setShowMessagePreview(enabled: Boolean)
    fun setNotifyTransfers(enabled: Boolean)
    fun setMirrorSmsNotifications(enabled: Boolean)
    fun setEnableTailscale(enabled: Boolean)
    fun setAllowPeerRelay(enabled: Boolean)
    fun updatePeerAccessConfig(deviceId: String, config: PeerAccessConfig)
    fun connectPeerViaRoute(deviceId: String, routeId: String? = null)
    fun setDownloadLocation(location: DownloadLocation)
    fun setCustomDownloadTree(treeUri: Uri)
    fun reportError(message: String)
    fun clearMessages()
    fun setUiVisible(visible: Boolean)
    fun clearError()
}
