package com.gammagamma.armada.cli

import com.gammagamma.armada.battery.StaticBatteryProvider
import com.gammagamma.armada.crypto.FileIdentityStore
import com.gammagamma.armada.discovery.DiscoverySource
import com.gammagamma.armada.discovery.NoopMdnsProvider
import com.gammagamma.armada.manager.ArmadaEvent
import com.gammagamma.armada.manager.ArmadaManager
import com.gammagamma.armada.manager.LocalInfo
import com.gammagamma.armada.manager.MessageDirection
import com.gammagamma.armada.manager.MessageRecord
import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.BatteryState
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.SharedUrlRecord
import com.gammagamma.armada.store.AtomicFilePairedDeviceStore
import com.gammagamma.armada.tailscale.TailscaleStatus
import com.gammagamma.armada.transfer.DirectoryFileOutputSink
import com.gammagamma.armada.transfer.TransferDirection
import com.gammagamma.armada.transfer.TransferItemInfo
import com.gammagamma.armada.transfer.TransferSnapshot
import com.gammagamma.armada.transfer.TransferStatus
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.PrintStream
import java.util.concurrent.CopyOnWriteArrayList

class CliTests {
    @get:Rule
    val tmp = TemporaryFolder()

    @Test
    fun parseArgsDefaultsAndFlags() {
        val defRes = parseArgs(emptyArray()) as ParseResult.Success
        assertEquals("./armada-data", defRes.options.dataDir)
        assertEquals(File("./armada-data/downloads"), defRes.options.resolvedDownloadDir())
        assertEquals("armada-android", defRes.options.name)
        assertEquals(51716, defRes.options.port)
        assertEquals(51717, defRes.options.udpPort)
        assertFalse(defRes.options.noUdp)
        assertTrue(defRes.options.udpTargets.isEmpty())
        assertFalse(defRes.options.noMdns)
        assertFalse(defRes.options.noTailscale)
        assertTrue(defRes.options.tailscalePeers.isEmpty())
        assertEquals(null, defRes.options.tailscaleSelfIp)
        assertTrue(defRes.options.toArmadaConfig().enableTailscale)
        assertEquals(10_000L, defRes.options.heartbeatMs)
        assertEquals(1_000L, defRes.options.backoffMs)
        assertFalse(defRes.options.json)
        assertEquals(16_000L, defRes.options.toArmadaConfig().maxBackoffMs)

        val customRes = parseArgs(
            arrayOf(
                "--data-dir", "/tmp/d1",
                "--download-dir", "/tmp/dl",
                "--name", "pixel-test",
                "--port", "0",
                "--udp-port", "0",
                "--no-udp",
                "--udp-target", "127.0.0.1:51718",
                "--udp-target", "10.0.0.2:51719",
                "--no-mdns",
                "--heartbeat-ms", "2500",
                "--backoff-ms", "50",
                "--json",
            ),
        ) as ParseResult.Success
        val opts = customRes.options
        assertEquals("/tmp/d1", opts.dataDir)
        assertEquals(File("/tmp/dl"), opts.resolvedDownloadDir())
        assertEquals("pixel-test", opts.name)
        assertEquals(0, opts.port)
        assertEquals(0, opts.udpPort)
        assertTrue(opts.noUdp)
        assertEquals(listOf(HostPort("127.0.0.1", 51718), HostPort("10.0.0.2", 51719)), opts.udpTargets)
        assertTrue(opts.noMdns)
        assertEquals(2500L, opts.heartbeatMs)
        assertEquals(50L, opts.backoffMs)
        assertTrue(opts.json)
        assertEquals(2_000L, opts.toArmadaConfig().maxBackoffMs)

        val cappedBackoff = (parseArgs(arrayOf("--backoff-ms", "5000")) as ParseResult.Success)
            .options.toArmadaConfig().maxBackoffMs
        assertEquals(30_000L, cappedBackoff)

        assertTrue(parseArgs(arrayOf("--help")) is ParseResult.Help)
        assertTrue(parseArgs(arrayOf("-h")) is ParseResult.Help)
        assertTrue(parseArgs(arrayOf("--unknown")) is ParseResult.Error)
        assertTrue(parseArgs(arrayOf("--port", "99999")) is ParseResult.Error)
        assertTrue(parseArgs(arrayOf("--port")) is ParseResult.Error)
        assertTrue(parseArgs(arrayOf("--tailscale-self-ip", "not-an-ip")) is ParseResult.Error)
        assertTrue(parseArgs(arrayOf("--tailscale-peer", "not-a-host")) is ParseResult.Error)

        val tsRes = parseArgs(
            arrayOf(
                "--no-tailscale",
                "--tailscale-peer", "100.70.189.105",
                "--tailscale-peer", "[fd7a:115c:a1e0::1]:51718",
                "--tailscale-self-ip", "100.80.34.26",
            ),
        ) as ParseResult.Success
        assertTrue(tsRes.options.noTailscale)
        assertFalse(tsRes.options.toArmadaConfig().enableTailscale)
        assertEquals(
            listOf(HostPort("100.70.189.105", 51717), HostPort("fd7a:115c:a1e0::1", 51718)),
            tsRes.options.tailscalePeers,
        )
        assertEquals("100.80.34.26", tsRes.options.tailscaleSelfIp)

        val capRes = parseArgs(
            arrayOf(
                "--capabilities", "files,messages,share_url",
                "--form-factor", "tablet",
            ),
        ) as ParseResult.Success
        assertEquals(listOf("files", "messages", "share_url"), capRes.options.capabilities)
        assertEquals(FormFactor.TABLET, capRes.options.formFactor)

        val noneCapRes = parseArgs(arrayOf("--capabilities", "none")) as ParseResult.Success
        assertTrue(noneCapRes.options.capabilities.isEmpty())
        assertTrue(parseArgs(arrayOf("--form-factor", "spaceship")) is ParseResult.Error)
    }

    @Test
    fun jsonSchemasMatchExactSpec() {
        val started = startedJson(
            LocalInfo(
                "id1",
                "armada-android",
                DeviceType.ANDROID,
                51716,
                null,
                "fp1",
                "spki1",
                TailscaleStatus(enabled = true, available = true, selfIp = "100.80.34.26", onlinePeerCount = 2),
            ),
        )
        assertEquals("started", started["event"]?.jsonPrimitive?.content)
        assertEquals("android", started["device_type"]?.jsonPrimitive?.content)
        assertEquals(JsonNull, started["udp_port"])
        val tsStarted = started["tailscale"]!!.jsonObject
        assertEquals(true, tsStarted["enabled"]?.jsonPrimitive?.boolean)
        assertEquals(true, tsStarted["available"]?.jsonPrimitive?.boolean)
        assertEquals("100.80.34.26", tsStarted["self_ip"]?.jsonPrimitive?.content)
        assertEquals(2, tsStarted["online_peer_count"]?.jsonPrimitive?.int)

        val tsChanged = eventToJson(
            ArmadaEvent.TailscaleStatusChanged(
                TailscaleStatus(enabled = true, available = true, selfIp = "100.73.237.55", onlinePeerCount = 3),
            ),
        )
        assertEquals("tailscale_status_changed", tsChanged["event"]?.jsonPrimitive?.content)
        assertEquals("100.73.237.55", tsChanged["status"]!!.jsonObject["self_ip"]?.jsonPrimitive?.content)

        val disc = eventToJson(
            ArmadaEvent.DiscoveryFound("d2", "linux-box", DeviceType.LINUX, HostPort("127.0.0.1", 51716), DiscoverySource.UDP),
        )
        assertEquals("discovered", disc["event"]?.jsonPrimitive?.content)
        assertEquals("127.0.0.1:51716", disc["addr"]?.jsonPrimitive?.content)
        assertEquals("udp", disc["source"]?.jsonPrimitive?.content)

        val lost = eventToJson(ArmadaEvent.DiscoveryLost("d2", DiscoverySource.MDNS))
        assertEquals("discovery_lost", lost["event"]?.jsonPrimitive?.content)
        assertEquals("mdns", lost["source"]?.jsonPrimitive?.content)

        val state = eventToJson(ArmadaEvent.PeerStateChanged("d2", ConnectionState.CONNECTED_AUTHENTICATED))
        assertEquals("state_changed", state["event"]?.jsonPrimitive?.content)
        assertEquals("connected_authenticated", state["state"]?.jsonPrimitive?.content)

        val preq = eventToJson(ArmadaEvent.PairingRequested("d2", "box", DeviceType.LINUX, "1234-5678", "fp2"))
        assertEquals("pairing_requested", preq["event"]?.jsonPrimitive?.content)
        assertEquals("1234-5678", preq["verification_code"]?.jsonPrimitive?.content)

        val paired = eventToJson(ArmadaEvent.Paired("d2", "box", DeviceType.LINUX, "fp2"))
        assertEquals("paired", paired["event"]?.jsonPrimitive?.content)

        val rej = eventToJson(ArmadaEvent.PairingRejected("d2", null))
        assertEquals("pairing_rejected", rej["event"]?.jsonPrimitive?.content)
        assertEquals(JsonNull, rej["reason"])

        val unp = eventToJson(ArmadaEvent.Unpaired("d2", "user_removed"))
        assertEquals("unpaired", unp["event"]?.jsonPrimitive?.content)
        assertEquals("user_removed", unp["reason"]?.jsonPrimitive?.content)

        val sec = eventToJson(ArmadaEvent.SecurityError("d2", HostPort("1.2.3.4", 5), "KEY_MISMATCH", "bad"))
        assertEquals("security_error", sec["event"]?.jsonPrimitive?.content)
        assertEquals("KEY_MISMATCH", sec["code"]?.jsonPrimitive?.content)
        assertFalse(sec.containsKey("addr"))

        val bat = eventToJson(ArmadaEvent.BatteryUpdated("d2", BatteryState(80, true, true)))
        assertEquals("battery_updated", bat["event"]?.jsonPrimitive?.content)
        assertEquals(80, bat["level"]?.jsonPrimitive?.int)
        assertEquals(true, bat["is_charging"]?.jsonPrimitive?.boolean)
        assertEquals(true, bat["is_present"]?.jsonPrimitive?.boolean)

        val snap = TransferSnapshot(
            transferId = "t1",
            peerId = "d2",
            direction = TransferDirection.INCOMING,
            status = TransferStatus.COMPLETED,
            items = listOf(TransferItemInfo("f1", "a.txt", 123L, "/tmp/a.txt", 123L, true)),
            bytesTransferred = 64L,
            totalBytes = 123L,
            error = "boom",
        )
        val tStart = eventToJson(ArmadaEvent.TransferOffered(snap))
        assertEquals("transfer_started", tStart["event"]?.jsonPrimitive?.content)
        assertEquals("d2", tStart["device_id"]?.jsonPrimitive?.content)
        assertEquals("incoming", tStart["direction"]?.jsonPrimitive?.content)
        assertEquals(listOf("a.txt"), tStart["files"]?.jsonArray?.map { it.jsonPrimitive.content })

        val tProg = eventToJson(ArmadaEvent.TransferProgress(snap))
        assertEquals("transfer_progress", tProg["event"]?.jsonPrimitive?.content)
        assertEquals(64L, tProg["bytes_transferred"]?.jsonPrimitive?.long)
        assertEquals(123L, tProg["total_bytes"]?.jsonPrimitive?.long)

        val tDone = eventToJson(ArmadaEvent.TransferCompleted(snap))
        assertEquals("transfer_completed", tDone["event"]?.jsonPrimitive?.content)
        assertEquals(listOf("/tmp/a.txt"), tDone["saved_paths"]?.jsonArray?.map { it.jsonPrimitive.content })

        val tCan = eventToJson(ArmadaEvent.TransferCancelled(snap))
        assertEquals("transfer_cancelled", tCan["event"]?.jsonPrimitive?.content)
        assertEquals("boom", tCan["reason"]?.jsonPrimitive?.content)

        val rec = MessageRecord("m1", "d2", MessageDirection.INCOMING, "hi \"there\"", 1234L)
        val mRecv = eventToJson(ArmadaEvent.MessageReceived(rec))
        assertEquals("message_received", mRecv["event"]?.jsonPrimitive?.content)
        val mObj = mRecv["message"]!!.jsonObject
        assertEquals("m1", mObj["id"]?.jsonPrimitive?.content)
        assertEquals("d2", mObj["device_id"]?.jsonPrimitive?.content)
        assertEquals("incoming", mObj["direction"]?.jsonPrimitive?.content)
        assertEquals("hi \"there\"", mObj["text"]?.jsonPrimitive?.content)
        assertEquals(1234L, mObj["timestamp_ms"]?.jsonPrimitive?.long)
        val mSent = eventToJson(ArmadaEvent.MessageSent(rec.copy(direction = MessageDirection.OUTGOING)))
        assertEquals("message_sent", mSent["event"]?.jsonPrimitive?.content)
        assertEquals("outgoing", mSent["message"]!!.jsonObject["direction"]?.jsonPrimitive?.content)

        val shareRec = SharedUrlRecord("s1", "d2", "https://example.com/a", "Example", 5678L)
        val uRecv = eventToJson(ArmadaEvent.UrlShared(shareRec))
        assertEquals("url_shared", uRecv["event"]?.jsonPrimitive?.content)
        val uObj = uRecv["share"]!!.jsonObject
        assertEquals("s1", uObj["share_id"]?.jsonPrimitive?.content)
        assertEquals("d2", uObj["device_id"]?.jsonPrimitive?.content)
        assertEquals("https://example.com/a", uObj["url"]?.jsonPrimitive?.content)
        assertEquals("Example", uObj["title"]?.jsonPrimitive?.content)
        assertEquals(5678L, uObj["timestamp_ms"]?.jsonPrimitive?.long)
        val uSent = eventToJson(ArmadaEvent.UrlSent(shareRec))
        assertEquals("url_sent", uSent["event"]?.jsonPrimitive?.content)

        val tFail = eventToJson(ArmadaEvent.TransferFailed(snap))
        assertEquals("transfer_failed", tFail["event"]?.jsonPrimitive?.content)
        assertEquals("boom", tFail["error"]?.jsonPrimitive?.content)

        val capUp = eventToJson(
            ArmadaEvent.CapabilitiesUpdated("d2", listOf("files", "sms"), FormFactor.PHONE),
        )
        assertEquals("capabilities_updated", capUp["event"]?.jsonPrimitive?.content)
        assertEquals("d2", capUp["device_id"]?.jsonPrimitive?.content)
        assertEquals(listOf("files", "sms"), capUp["capabilities"]?.jsonArray?.map { it.jsonPrimitive.content })
        assertEquals("phone", capUp["form_factor"]?.jsonPrimitive?.content)

        val accessEv = eventToJson(ArmadaEvent.PeerAccessUpdated("d2"))
        assertEquals("peer_access_updated", accessEv["event"]?.jsonPrimitive?.content)
        assertEquals("d2", accessEv["device_id"]?.jsonPrimitive?.content)

        val relayEv = eventToJson(ArmadaEvent.RelayStatusChanged(allowPeerRelay = false, activeTunnels = 2))
        assertEquals("relay_status_changed", relayEv["event"]?.jsonPrimitive?.content)
        assertEquals(false, relayEv["allow_peer_relay"]?.jsonPrimitive?.boolean)
        assertEquals(2, relayEv["active_tunnels"]?.jsonPrimitive?.int)
    }

    @Test
    fun endToEndCliCommandsPairBatteryAndTransfer() = runBlocking {
        val dirA = tmp.newFolder("cli_a")
        val dirB = tmp.newFolder("cli_b")
        val dlB = File(dirB, "downloads")

        val optsA = CliOptions(
            dataDir = dirA.absolutePath,
            name = "cli-a",
            port = 0,
            udpPort = 0,
            noUdp = true,
            heartbeatMs = 500L,
            backoffMs = 100L,
            json = true,
        )
        val optsB = CliOptions(
            dataDir = dirB.absolutePath,
            downloadDir = dlB.absolutePath,
            name = "cli-b",
            port = 0,
            udpPort = 0,
            noUdp = true,
            heartbeatMs = 500L,
            backoffMs = 100L,
            json = true,
        )

        val mgrA = ArmadaManager(
            optsA.toArmadaConfig(),
            FileIdentityStore(dirA),
            AtomicFilePairedDeviceStore(dirA),
            DirectoryFileOutputSink(optsA.resolvedDownloadDir()),
            NoopMdnsProvider,
            StaticBatteryProvider(BatteryState()),
        )
        val mgrB = ArmadaManager(
            optsB.toArmadaConfig(),
            FileIdentityStore(dirB),
            AtomicFilePairedDeviceStore(dirB),
            DirectoryFileOutputSink(optsB.resolvedDownloadDir()),
            NoopMdnsProvider,
            StaticBatteryProvider(BatteryState()),
        )

        val outA = ByteArrayOutputStream()
        val errA = ByteArrayOutputStream()
        val outB = ByteArrayOutputStream()
        val errB = ByteArrayOutputStream()
        val emitterA = OutputEmitter(true, PrintStream(outA, true), PrintStream(errA, true))
        val emitterB = OutputEmitter(true, PrintStream(outB, true), PrintStream(errB, true))

        val eventsA = CopyOnWriteArrayList<JsonObject>()
        val eventsB = CopyOnWriteArrayList<JsonObject>()
        val pairReqReceived = CompletableDeferred<String>()
        val batteryReceived = CompletableDeferred<JsonObject>()
        val transferCompletedB = CompletableDeferred<JsonObject>()

        val jobA = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) {
            mgrA.events.collect { evt ->
                val json = eventToJson(evt)
                eventsA.add(json)
                emitterA.emitEvent(evt)
            }
        }
        val jobB = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) {
            mgrB.events.collect { evt ->
                val json = eventToJson(evt)
                eventsB.add(json)
                emitterB.emitEvent(evt)
                when (evt) {
                    is ArmadaEvent.PairingRequested -> pairReqReceived.complete(evt.deviceId)
                    is ArmadaEvent.BatteryUpdated -> {
                        if (evt.battery.level == 77) {
                            batteryReceived.complete(json)
                        }
                    }
                    is ArmadaEvent.TransferCompleted -> transferCompletedB.complete(json)
                    else -> Unit
                }
            }
        }

        try {
            mgrA.start()
            mgrB.start()
            val infoA = mgrA.localInfo()
            val infoB = mgrB.localInfo()

            assertTrue(executeCommand("info", mgrA, emitterA))
            assertTrue(executeCommand("pair 127.0.0.1:${infoB.tcpPort}", mgrA, emitterA))
            val reqFromId = withTimeout(5000L) { pairReqReceived.await() }
            assertEquals(infoA.deviceId, reqFromId)
            assertTrue(executeCommand("approve $reqFromId", mgrB, emitterB))

            // Wait briefly for PairResponse processing on A
            withTimeout(5000L) {
                while (eventsA.none { it["event"]?.jsonPrimitive?.content == "paired" }) {
                    kotlinx.coroutines.delay(25)
                }
            }

            assertTrue(executeCommand("battery 77 true", mgrA, emitterA))
            val batEvt = withTimeout(5000L) { batteryReceived.await() }
            assertEquals(77, batEvt["level"]?.jsonPrimitive?.int)
            assertEquals(true, batEvt["is_charging"]?.jsonPrimitive?.boolean)

            val srcFile = File(tmp.root, "hello.txt").apply { writeText("armada cli payload") }
            assertTrue(executeCommand("send ${infoB.deviceId} \"${srcFile.absolutePath}\"", mgrA, emitterA))
            val doneEvt = withTimeout(5000L) { transferCompletedB.await() }
            val savedPaths = doneEvt["saved_paths"]!!.jsonArray.map { it.jsonPrimitive.content }
            assertEquals(1, savedPaths.size)
            assertEquals("armada cli payload", File(savedPaths[0]).readText())

            val msgReceivedB = withTimeout(5000L) {
                val waiter = CompletableDeferred<JsonObject>()
                val w = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) {
                    mgrB.events.collect { e -> if (e is ArmadaEvent.MessageReceived) waiter.complete(eventToJson(e)) }
                }
                assertTrue(executeCommand("send-message ${infoB.deviceId} hello   from \"cli  a\"", mgrA, emitterA))
                val r = waiter.await()
                w.cancelAndJoin()
                r
            }
            assertEquals("hello from cli  a", msgReceivedB["message"]!!.jsonObject["text"]?.jsonPrimitive?.content)
            assertTrue(executeCommand("messages", mgrA, emitterA))
            assertTrue(executeCommand("messages ${infoB.deviceId}", mgrA, emitterA))
            assertTrue(executeCommand("messages", mgrB, emitterB))
            assertTrue(executeCommand("send-message ${infoB.deviceId}", mgrA, emitterA))
            assertTrue(executeCommand("send-message ${infoB.deviceId} \"\"", mgrA, emitterA))

            val urlReceivedB = withTimeout(5000L) {
                val waiter = CompletableDeferred<JsonObject>()
                val w = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) {
                    mgrB.events.collect { e -> if (e is ArmadaEvent.UrlShared) waiter.complete(eventToJson(e)) }
                }
                assertTrue(executeCommand("share-url ${infoB.deviceId} HTTPS://Example.org/post \"Cool Post\"", mgrA, emitterA))
                val r = waiter.await()
                w.cancelAndJoin()
                r
            }
            assertEquals("https://Example.org/post", urlReceivedB["share"]!!.jsonObject["url"]?.jsonPrimitive?.content)
            assertEquals("Cool Post", urlReceivedB["share"]!!.jsonObject["title"]?.jsonPrimitive?.content)
            assertTrue(executeCommand("share-url ${infoB.deviceId} file:///etc/passwd", mgrA, emitterA))

            assertTrue(executeCommand("peers", mgrA, emitterA))
            assertTrue(executeCommand("set-capabilities files,messages", mgrA, emitterA))
            assertTrue(executeCommand("set-capabilities none", mgrA, emitterA))
            assertTrue(executeCommand("set-relay off", mgrA, emitterA))
            assertTrue(executeCommand("set-relay on", mgrA, emitterA))
            assertTrue(executeCommand("access-list ${infoB.deviceId}", mgrA, emitterA))
            assertTrue(executeCommand("access-add ${infoB.deviceId} lan 127.0.0.1:${infoB.tcpPort} \"Home LAN\"", mgrA, emitterA))
            val addedId = mgrA.getPeerAccessConfig(infoB.deviceId).accessMethods.first().id
            assertTrue(executeCommand("access-prefer ${infoB.deviceId} $addedId", mgrA, emitterA))
            assertTrue(executeCommand("access-toggle ${infoB.deviceId} auto_relay off", mgrA, emitterA))
            assertTrue(executeCommand("access-remove ${infoB.deviceId} $addedId", mgrA, emitterA))
            assertTrue(executeCommand("battery none false", mgrA, emitterA))
            assertTrue(executeCommand("network-changed", mgrA, emitterA))
            assertTrue(executeCommand("discover", mgrA, emitterA))
            assertTrue(executeCommand("send ${infoB.deviceId} /does/not/exist.bin", mgrA, emitterA))

            assertFalse(executeCommand("quit", mgrA, emitterA))
            assertFalse(executeCommand("quit", mgrB, emitterB))

            val linesA = outA.toString(Charsets.UTF_8).trim().lines()
            assertTrue(linesA.isNotEmpty())
            val parsedA = linesA.map { ArmadaJson.parseToJsonElement(it).jsonObject }
            val cmdResultsA = parsedA.filter { it["event"]?.jsonPrimitive?.content == "command_result" }
            assertTrue(cmdResultsA.any { it["cmd"]?.jsonPrimitive?.content == "peers" && it["ok"]?.jsonPrimitive?.boolean == true && it["data"] is JsonArray })
            val msgResults = cmdResultsA.filter { it["cmd"]?.jsonPrimitive?.content == "messages" }
            assertEquals(2, msgResults.size)
            assertTrue(msgResults.all { it["ok"]?.jsonPrimitive?.boolean == true && (it["data"] as JsonArray).size == 1 })
            val sendMsgResults = cmdResultsA.filter { it["cmd"]?.jsonPrimitive?.content == "send-message" }
            assertEquals(listOf(true, false, false), sendMsgResults.map { it["ok"]?.jsonPrimitive?.boolean })
            assertTrue(parsedA.any { it["event"]?.jsonPrimitive?.content == "message_sent" })
            assertTrue(cmdResultsA.any { it["cmd"]?.jsonPrimitive?.content == "send" && it["ok"]?.jsonPrimitive?.boolean == false })
            assertTrue(cmdResultsA.last()["cmd"]?.jsonPrimitive?.content == "quit" && cmdResultsA.last()["ok"]?.jsonPrimitive?.boolean == true)
            assertEquals("", errA.toString(Charsets.UTF_8))
            assertEquals("", errB.toString(Charsets.UTF_8))
        } finally {
            runCatching { mgrA.shutdown() }
            runCatching { mgrB.shutdown() }
            jobA.cancelAndJoin()
            jobB.cancelAndJoin()
        }
    }
}
