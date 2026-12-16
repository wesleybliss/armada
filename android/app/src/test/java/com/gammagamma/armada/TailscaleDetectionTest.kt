package com.gammagamma.armada

import com.gammagamma.armada.tailscale.parseTailscaleLinkProperties
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.InetAddress

class TailscaleDetectionTest {
    @Test
    fun parsesAndroidTailscaleVpnLinkProperties() {
        val snap = parseTailscaleLinkProperties(
            linkAddresses = listOf(
                InetAddress.getByName("100.73.237.55"),
                InetAddress.getByName("fd7a:115c:a1e0::1501:ed37"),
            ),
            dnsAddresses = listOf(
                InetAddress.getByName("100.100.100.100"),
                InetAddress.getByName("fd7a:115c:a1e0::53"),
            ),
            domains = "ide-cherimoya.ts.net",
            ipv4HostRoutes = listOf(
                InetAddress.getByName("100.73.237.55"), // self IP must be excluded
                InetAddress.getByName("100.80.34.26"),  // geekom-a7
                InetAddress.getByName("100.70.189.105"), // laughingman
                InetAddress.getByName("100.71.193.43"), // wesleys-tab-s9
                InetAddress.getByName("100.100.100.100"), // Tailscale DNS excluded
                InetAddress.getByName("192.168.1.50"), // LAN subnet route excluded
            ),
        )

        assertTrue(snap.available)
        assertEquals("100.73.237.55", snap.selfIp)
        assertEquals("ide-cherimoya.ts.net", snap.magicDnsSuffix)
        assertEquals(
            listOf("100.80.34.26", "100.70.189.105", "100.71.193.43"),
            snap.peers.map { it.ip },
        )
    }

    @Test
    fun ignoresNonTailscaleVpnLinkProperties() {
        val snap = parseTailscaleLinkProperties(
            linkAddresses = listOf(InetAddress.getByName("10.8.0.2")),
            dnsAddresses = listOf(InetAddress.getByName("1.1.1.1")),
            domains = "vpn.example.com",
            ipv4HostRoutes = listOf(InetAddress.getByName("10.8.0.1")),
        )

        assertFalse(snap.available)
        assertEquals(null, snap.selfIp)
        assertTrue(snap.peers.isEmpty())
    }
}
