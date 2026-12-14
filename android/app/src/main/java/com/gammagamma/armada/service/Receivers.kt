package com.gammagamma.armada.service

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class PairingActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val deviceId = intent.getStringExtra(ArmadaForegroundService.EXTRA_DEVICE_ID) ?: return
        val action = intent.action ?: return
        val svcIntent = Intent(context, ArmadaForegroundService::class.java).apply {
            this.action = action
            putExtra(ArmadaForegroundService.EXTRA_DEVICE_ID, deviceId)
        }
        runCatching { context.startService(svcIntent) }
    }
}

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action
        if (action == Intent.ACTION_BOOT_COMPLETED || action == Intent.ACTION_MY_PACKAGE_REPLACED) {
            runCatching { ArmadaForegroundService.start(context) }
        }
    }
}
