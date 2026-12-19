package com.gammagamma.armada.platform

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Telephony
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.ProtocolConstants

internal fun resolveHasTelephonySms(
    sdkInt: Int,
    hasTelephony: Boolean,
    hasTelephonyMessaging: Boolean,
    hasTelephonyData: Boolean,
    hasTelephonyCalling: Boolean,
    defaultSmsPackage: String?,
): Boolean {
    if (sdkInt >= Build.VERSION_CODES.TIRAMISU && hasTelephonyMessaging) {
        return true
    }
    if (!hasTelephony) {
        return false
    }
    if (sdkInt >= Build.VERSION_CODES.TIRAMISU && (hasTelephonyData || hasTelephonyCalling)) {
        return !defaultSmsPackage.isNullOrBlank()
    }
    return true
}

fun detectHasTelephonySms(context: Context): Boolean {
    val pm = context.packageManager
    val hasTelephony = pm.hasSystemFeature(PackageManager.FEATURE_TELEPHONY)
    val hasMessaging = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        pm.hasSystemFeature(PackageManager.FEATURE_TELEPHONY_MESSAGING)
    } else {
        false
    }
    val hasData = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        pm.hasSystemFeature(PackageManager.FEATURE_TELEPHONY_DATA)
    } else {
        false
    }
    val hasCalling = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        pm.hasSystemFeature(PackageManager.FEATURE_TELEPHONY_CALLING)
    } else {
        false
    }
    val defaultSmsPackage = runCatching { Telephony.Sms.getDefaultSmsPackage(context) }.getOrNull()
    return resolveHasTelephonySms(
        sdkInt = Build.VERSION.SDK_INT,
        hasTelephony = hasTelephony,
        hasTelephonyMessaging = hasMessaging,
        hasTelephonyData = hasData,
        hasTelephonyCalling = hasCalling,
        defaultSmsPackage = defaultSmsPackage,
    )
}

internal fun resolveFormFactor(smallestScreenWidthDp: Int): FormFactor =
    if (smallestScreenWidthDp >= 600) FormFactor.TABLET else FormFactor.PHONE

fun detectFormFactor(context: Context): FormFactor =
    resolveFormFactor(context.resources.configuration.smallestScreenWidthDp)

fun computeAndroidCapabilities(mirrorSmsNotifications: Boolean): List<String> = buildList {
    add(ProtocolConstants.CAP_FILES)
    add(ProtocolConstants.CAP_MESSAGES)
    add(ProtocolConstants.CAP_SHARE_URL)
    if (mirrorSmsNotifications) {
        add(ProtocolConstants.CAP_SMS)
    }
}
