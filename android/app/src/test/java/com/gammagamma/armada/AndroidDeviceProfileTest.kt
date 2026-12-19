package com.gammagamma.armada

import android.os.Build
import com.gammagamma.armada.platform.computeAndroidCapabilities
import com.gammagamma.armada.platform.resolveFormFactor
import com.gammagamma.armada.platform.resolveHasTelephonySms
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.ProtocolConstants
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidDeviceProfileTest {
    @Test
    fun resolveHasTelephonySmsHandlesPhonesAndTablets() {
        // API 30 phone
        assertTrue(
            resolveHasTelephonySms(
                sdkInt = Build.VERSION_CODES.R,
                hasTelephony = true,
                hasTelephonyMessaging = false,
                hasTelephonyData = false,
                hasTelephonyCalling = false,
                defaultSmsPackage = "com.google.android.apps.messaging",
            ),
        )
        // API 34 phone with explicit messaging feature
        assertTrue(
            resolveHasTelephonySms(
                sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
                hasTelephony = true,
                hasTelephonyMessaging = true,
                hasTelephonyData = true,
                hasTelephonyCalling = true,
                defaultSmsPackage = "com.google.android.apps.messaging",
            ),
        )
        // Wi-Fi tablet
        assertFalse(
            resolveHasTelephonySms(
                sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
                hasTelephony = false,
                hasTelephonyMessaging = false,
                hasTelephonyData = false,
                hasTelephonyCalling = false,
                defaultSmsPackage = null,
            ),
        )
        // Data-only LTE tablet (granular data flag without messaging and without default SMS app)
        assertFalse(
            resolveHasTelephonySms(
                sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
                hasTelephony = true,
                hasTelephonyMessaging = false,
                hasTelephonyData = true,
                hasTelephonyCalling = false,
                defaultSmsPackage = null,
            ),
        )
        // Cellular tablet that actually has SMS capability and a default SMS app
        assertTrue(
            resolveHasTelephonySms(
                sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
                hasTelephony = true,
                hasTelephonyMessaging = false,
                hasTelephonyData = true,
                hasTelephonyCalling = false,
                defaultSmsPackage = "com.samsung.android.messaging",
            ),
        )
    }

    @Test
    fun resolveFormFactorUsesSmallestScreenWidthDp() {
        assertEquals(FormFactor.PHONE, resolveFormFactor(360))
        assertEquals(FormFactor.PHONE, resolveFormFactor(599))
        assertEquals(FormFactor.TABLET, resolveFormFactor(600))
        assertEquals(FormFactor.TABLET, resolveFormFactor(800))
    }

    @Test
    fun computeAndroidCapabilitiesIncludesOrOmitsSms() {
        assertEquals(
            listOf(
                ProtocolConstants.CAP_FILES,
                ProtocolConstants.CAP_MESSAGES,
                ProtocolConstants.CAP_SHARE_URL,
            ),
            computeAndroidCapabilities(false),
        )
        assertEquals(
            listOf(
                ProtocolConstants.CAP_FILES,
                ProtocolConstants.CAP_MESSAGES,
                ProtocolConstants.CAP_SHARE_URL,
                ProtocolConstants.CAP_SMS,
            ),
            computeAndroidCapabilities(true),
        )
    }
}
