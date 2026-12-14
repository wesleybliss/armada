package com.gammagamma.armada.battery

import com.gammagamma.armada.protocol.BatteryState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

interface BatteryProvider {
    val state: StateFlow<BatteryState>
    fun current(): BatteryState = state.value
    fun stop() {}
}

class StaticBatteryProvider(initial: BatteryState = BatteryState()) : BatteryProvider {
    private val _state = MutableStateFlow(initial)
    override val state: StateFlow<BatteryState> = _state.asStateFlow()

    fun set(newState: BatteryState) {
        _state.value = newState
    }
}
