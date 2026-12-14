package com.gammagamma.armada.platform

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import androidx.core.content.ContextCompat
import com.gammagamma.armada.battery.BatteryProvider
import com.gammagamma.armada.protocol.BatteryState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

class AndroidBatteryProvider(private val context: Context) : BatteryProvider {
    private val _state = MutableStateFlow(readFallbackBattery())
    override val state: StateFlow<BatteryState> = _state.asStateFlow()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context?, intent: Intent?) {
            if (intent?.action != Intent.ACTION_BATTERY_CHANGED) return
            val present = intent.getBooleanExtra(BatteryManager.EXTRA_PRESENT, true)
            if (!present) {
                _state.value = BatteryState(level = null, isCharging = false, isPresent = false)
                return
            }
            val rawLevel = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            val pct = if (rawLevel >= 0) ((rawLevel * 100f) / scale).toInt().coerceIn(0, 100) else null
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
            val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                status == BatteryManager.BATTERY_STATUS_FULL ||
                plugged != 0
            _state.value = BatteryState(level = pct, isCharging = charging, isPresent = true)
        }
    }

    init {
        val filter = IntentFilter(Intent.ACTION_BATTERY_CHANGED)
        val sticky = ContextCompat.registerReceiver(context, receiver, filter, ContextCompat.RECEIVER_EXPORTED)
        if (sticky != null) {
            receiver.onReceive(context, sticky)
        }
        // Fallback periodic refresh every 5 minutes
        scope.launch {
            while (isActive) {
                delay(300_000L)
                val fallback = readFallbackBattery()
                if (fallback != _state.value) {
                    _state.value = fallback
                }
            }
        }
    }

    private fun readFallbackBattery(): BatteryState {
        val bm = context.getSystemService(Context.BATTERY_SERVICE) as? BatteryManager
            ?: return BatteryState()
        val cap = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
        val level = if (cap in 0..100) cap else null
        return BatteryState(
            level = level,
            isCharging = bm.isCharging,
            isPresent = level != null,
        )
    }

    override fun stop() {
        runCatching { context.unregisterReceiver(receiver) }
        scope.cancel()
    }
}
