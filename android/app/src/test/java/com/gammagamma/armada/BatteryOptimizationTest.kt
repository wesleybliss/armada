package com.gammagamma.armada

import org.junit.Assert.assertEquals
import org.junit.Test

class BatteryOptimizationTest {
    @Test
    fun includesDirectRequestFirstWhenPermissionGranted() {
        val specs = batteryOptimizationIntentSpecs(
            packageName = "com.gammagamma.armada",
            hasDirectRequestPermission = true,
        )
        assertEquals(
            listOf(
                BatteryOptimizationIntentSpec(
                    action = "android.settings.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS",
                    dataUri = "package:com.gammagamma.armada",
                ),
                BatteryOptimizationIntentSpec(
                    action = "android.settings.IGNORE_BATTERY_OPTIMIZATION_SETTINGS",
                    dataUri = null,
                ),
                BatteryOptimizationIntentSpec(
                    action = "android.settings.APPLICATION_DETAILS_SETTINGS",
                    dataUri = "package:com.gammagamma.armada",
                ),
            ),
            specs,
        )
    }

    @Test
    fun skipsDirectRequestAndUsesFallbacksWhenPermissionMissing() {
        val specs = batteryOptimizationIntentSpecs(
            packageName = "com.gammagamma.armada",
            hasDirectRequestPermission = false,
        )
        assertEquals(
            listOf(
                BatteryOptimizationIntentSpec(
                    action = "android.settings.IGNORE_BATTERY_OPTIMIZATION_SETTINGS",
                    dataUri = null,
                ),
                BatteryOptimizationIntentSpec(
                    action = "android.settings.APPLICATION_DETAILS_SETTINGS",
                    dataUri = "package:com.gammagamma.armada",
                ),
            ),
            specs,
        )
    }
}
