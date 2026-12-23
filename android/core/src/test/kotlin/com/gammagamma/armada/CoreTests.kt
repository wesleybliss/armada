package com.gammagamma.armada

import com.gammagamma.armada.battery.StaticBatteryProvider
import com.gammagamma.armada.crypto.DeviceIdentity
import com.gammagamma.armada.crypto.FileIdentityStore
import com.gammagamma.armada.crypto.computeSas
import com.gammagamma.armada.crypto.sha256Hex
import com.gammagamma.armada.discovery.DiscoveredDevice
import com.gammagamma.armada.discovery.DiscoveryEvent
import com.gammagamma.armada.discovery.DiscoverySource
import com.gammagamma.armada.discovery.MdnsDiscoveryProvider
import com.gammagamma.armada.discovery.NoopMdnsProvider
import com.gammagamma.armada.manager.ArmadaConfig
import com.gammagamma.armada.manager.ArmadaEvent
import com.gammagamma.armada.manager.ArmadaManager
import com.gammagamma.armada.manager.MessageDirection
import com.gammagamma.armada.manager.MessageRecord
import com.gammagamma.armada.protocol.ArmadaJson
import com.gammagamma.armada.protocol.BatteryState
import com.gammagamma.armada.protocol.BatteryStatusPayload
import com.gammagamma.armada.protocol.CapabilitiesUpdatedPayload
import com.gammagamma.armada.protocol.ConnectionState
import com.gammagamma.armada.protocol.ControlMessage
import com.gammagamma.armada.protocol.DataStreamFooter
import com.gammagamma.armada.protocol.DataStreamHeader
import com.gammagamma.armada.protocol.DeviceType
import com.gammagamma.armada.protocol.FileAcceptPayload
import com.gammagamma.armada.protocol.FileOfferItem
import com.gammagamma.armada.protocol.FileOfferPayload
import com.gammagamma.armada.protocol.FormFactor
import com.gammagamma.armada.protocol.FrameCodec
import com.gammagamma.armada.protocol.HelloPayload
import com.gammagamma.armada.protocol.HostPort
import com.gammagamma.armada.protocol.PairRequestPayload
import com.gammagamma.armada.protocol.PairResponsePayload
import com.gammagamma.armada.protocol.PingPayload
import com.gammagamma.armada.protocol.ProtocolConstants
import com.gammagamma.armada.protocol.ProtocolException
import com.gammagamma.armada.protocol.ShareUrlPayload
import com.gammagamma.armada.protocol.SmsAttachmentInfo
import com.gammagamma.armada.protocol.SmsConversationSummary
import com.gammagamma.armada.protocol.SmsConversationsRequestPayload
import com.gammagamma.armada.protocol.SmsConversationsResponsePayload
import com.gammagamma.armada.protocol.SmsMessage
import com.gammagamma.armada.protocol.SmsMessagesRequestPayload
import com.gammagamma.armada.protocol.SmsMessagesResponsePayload
import com.gammagamma.armada.protocol.SmsNotificationDismissedPayload
import com.gammagamma.armada.protocol.SmsNotificationPayload
import com.gammagamma.armada.protocol.SmsReplyPayload
import com.gammagamma.armada.protocol.SmsReplyResultPayload
import com.gammagamma.armada.protocol.SmsStyleKind
import com.gammagamma.armada.protocol.SmsStyleSpan
import com.gammagamma.armada.protocol.SmsTransport
import com.gammagamma.armada.protocol.TextMessagePayload
import com.gammagamma.armada.protocol.encodeMdnsCaps
import com.gammagamma.armada.protocol.isValidMessageText
import com.gammagamma.armada.protocol.isValidShareUrl
import com.gammagamma.armada.protocol.isValidSmsReplyText
import com.gammagamma.armada.protocol.normalizeCapabilities
import com.gammagamma.armada.protocol.normalizeShareTitle
import com.gammagamma.armada.protocol.parseMdnsCaps
import com.gammagamma.armada.protocol.supportsSms
import com.gammagamma.armada.protocol.validateAndNormalizeShareUrl
import com.gammagamma.armada.store.AtomicFilePairedDeviceStore
import com.gammagamma.armada.store.InMemoryMessageStore
import com.gammagamma.armada.store.MessageStore
import com.gammagamma.armada.store.PERSISTENT_MAX_MESSAGES
import com.gammagamma.armada.tailscale.ConnectionTransport
import com.gammagamma.armada.tailscale.NoopTailscaleProvider
import com.gammagamma.armada.tailscale.StaticTailscaleProvider
import com.gammagamma.armada.tailscale.TailscalePeer
import com.gammagamma.armada.tailscale.TailscaleProvider
import com.gammagamma.armada.tailscale.TailscaleSnapshot
import com.gammagamma.armada.tailscale.isTailscaleDnsIp
import com.gammagamma.armada.tailscale.isTailscaleHost
import com.gammagamma.armada.tailscale.isTailscaleIp
import com.gammagamma.armada.tailscale.isTailscaleIpv4
import com.gammagamma.armada.tailscale.isTailscaleIpv6
import com.gammagamma.armada.tailscale.parseNumericIp
import com.gammagamma.armada.tailscale.resolveConnectTarget
import com.gammagamma.armada.tailscale.sortCandidateAddresses
import com.gammagamma.armada.transfer.DirectoryFileOutputSink
import com.gammagamma.armada.transfer.LocalFileInputSource
import com.gammagamma.armada.transfer.TransferStatus
import com.gammagamma.armada.transport.ArmadaTlsContext
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.util.Locale

class CoreTests {
    @get:Rule
    val tmp = TemporaryFolder()

    private fun testConfig(name: String): ArmadaConfig = ArmadaConfig(
        deviceName = name,
        deviceType = DeviceType.ANDROID,
        tcpPort = 0,
        udpPort = 0,
        enableUdp = false,
        heartbeatIntervalMs = 250L,
        baseBackoffMs = 80L,
        maxBackoffMs = 400L,
        enableTailscale = false,
    )

    private class FakeMdnsProvider(
        private val onRefreshCallback: (FakeMdnsProvider) -> Unit = {},
    ) : MdnsDiscoveryProvider {
        @Volatile
        private var onEvent: ((DiscoveryEvent) -> Unit)? = null

        override fun start(
            deviceId: String,
            deviceName: String,
            deviceType: DeviceType,
            tcpPort: Int,
            fpPrefix: String,
            onEvent: (DiscoveryEvent) -> Unit,
        ) {
            this.onEvent = onEvent
        }

        override fun refresh() {
            onRefreshCallback(this)
        }

        override fun stop() {
            onEvent = null
        }

        fun emitFound(
            deviceId: String,
            deviceName: String,
            addr: HostPort,
            deviceType: DeviceType = DeviceType.LINUX,
            fpPrefix: String = "00000000",
        ) {
            onEvent?.invoke(
                DiscoveryEvent.Found(
                    DiscoveredDevice(
                        deviceId = deviceId,
                        deviceName = deviceName,
                        deviceType = deviceType,
                        addr = addr,
                        fpPrefix = fpPrefix,
                        source = DiscoverySource.MDNS,
                    ),
                ),
            )
        }

        fun emitLost(deviceId: String) {
            onEvent?.invoke(DiscoveryEvent.Lost(deviceId, DiscoverySource.MDNS))
        }
    }

    private fun createManager(
        dir: File,
        name: String,
        bat: StaticBatteryProvider = StaticBatteryProvider(),
        mdnsProvider: MdnsDiscoveryProvider = NoopMdnsProvider,
        tailscaleProvider: TailscaleProvider = NoopTailscaleProvider,
        configOverride: (ArmadaConfig) -> ArmadaConfig = { it },
    ): ArmadaManager {
        val dataDir = File(dir, "data").apply { mkdirs() }
        val dlDir = File(dir, "downloads").apply { mkdirs() }
        return ArmadaManager(
            config = configOverride(testConfig(name)),
            identityStore = FileIdentityStore(dataDir),
            pairedStore = AtomicFilePairedDeviceStore(dataDir),
            outputSink = DirectoryFileOutputSink(dlDir),
            mdnsProvider = mdnsProvider,
            batteryProvider = bat,
            tailscaleProvider = tailscaleProvider,
        )
    }

    private suspend inline fun <reified T : ArmadaEvent> waitForEvent(
        mgr: ArmadaManager,
        timeoutMs: Long = 5000L,
        crossinline pred: (T) -> Boolean = { true },
    ): T = withTimeout(timeoutMs) {
        mgr.events.first { evt -> evt is T && pred(evt) } as T
    }

    @Test
    fun protocolFramingAndSasVector() {
        val fpA = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        val fpB = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
        val sas1 = computeSas(fpA, fpB)
        val sas2 = computeSas(fpB, fpA)
        assertEquals(sas1, sas2)
        assertEquals(9, sas1.length)
        assertEquals('-', sas1[4])

        val digest = MessageDigest.getInstance("SHA-256").digest("$fpA:$fpB".toByteArray(Charsets.UTF_8))
        val n = (((digest[0].toLong() and 0xffL) shl 24) or
            ((digest[1].toLong() and 0xffL) shl 16) or
            ((digest[2].toLong() and 0xffL) shl 8) or
            (digest[3].toLong() and 0xffL)) % 100_000_000L
        val expected = "%04d-%04d".format(Locale.ROOT, n / 10_000L, n % 10_000L)
        assertEquals(expected, sas1)

        val msg = ControlMessage.Hello(
            HelloPayload(
                deviceId = "id-1",
                deviceName = "pixel",
                deviceType = DeviceType.ANDROID,
                protocolVersion = ProtocolConstants.PROTOCOL_VERSION,
                tcpPort = 51716,
                certFingerprint = fpA,
            ),
        )
        val baos = ByteArrayOutputStream()
        FrameCodec.writeControlMessage(DataOutputStream(baos), msg)
        val decoded = FrameCodec.readControlMessage(DataInputStream(ByteArrayInputStream(baos.toByteArray())))
        assertEquals(msg, decoded)

        var threw = false
        try {
            val bad = ByteArrayOutputStream()
            DataOutputStream(bad).writeInt(ProtocolConstants.MAX_FRAME_LEN + 1)
            FrameCodec.readFrame(DataInputStream(ByteArrayInputStream(bad.toByteArray())))
        } catch (_: ProtocolException) {
            threw = true
        }
        assertTrue(threw)
    }

    @Test
    fun identityPersistenceAndMtlsLoopback() = runBlocking {
        val dirA = tmp.newFolder("id_a")
        val dirB = tmp.newFolder("id_b")

        val idA1 = FileIdentityStore(dirA).loadOrCreate()
        val idA2 = FileIdentityStore(dirA).loadOrCreate()
        assertEquals(idA1.deviceId, idA2.deviceId)
        assertEquals(idA1.certFingerprint, idA2.certFingerprint)
        assertEquals(idA1.spkiFingerprint, idA2.spkiFingerprint)

        val idB = FileIdentityStore(dirB).loadOrCreate()
        assertNotEquals(idA1.deviceId, idB.deviceId)

        val tlsA = ArmadaTlsContext(idA1)
        val tlsB = ArmadaTlsContext(idB)

        val srv = tlsA.createServerSocket(0)
        val port = srv.localPort

        val srvJob = launch(Dispatchers.IO) {
            val s = srv.accept() as javax.net.ssl.SSLSocket
            s.startHandshake()
            val fp = ArmadaTlsContext.peerFingerprint(s)
            assertEquals(idB.certFingerprint, fp)
            val inp = DataInputStream(s.inputStream)
            val out = DataOutputStream(s.outputStream)
            val buf = ByteArray(4)
            inp.readFully(buf)
            assertEquals("ping", String(buf))
            out.write("pong".toByteArray())
            out.flush()
            s.close()
        }

        val c = tlsB.connect(InetSocketAddress("127.0.0.1", port))
        assertEquals(idA1.certFingerprint, ArmadaTlsContext.peerFingerprint(c))
        c.outputStream.write("ping".toByteArray())
        c.outputStream.flush()
        val resp = ByteArray(4)
        DataInputStream(c.inputStream).readFully(resp)
        assertEquals("pong", String(resp))
        c.close()
        srvJob.join()
        srv.close()
    }

    @Test
    fun unpairedAuthGateRejectsPrivilegedMessages() = runBlocking {
        val dirA = tmp.newFolder("gate_a")
        val dirB = tmp.newFolder("gate_b")
        val mgrA = createManager(dirA, "node-a")
        mgrA.start()
        val infoA = mgrA.localInfo()

        val idB = FileIdentityStore(dirB).loadOrCreate()
        val tlsB = ArmadaTlsContext(idB)
        val sock = tlsB.connect(InetSocketAddress("127.0.0.1", infoA.tcpPort))
        val out = DataOutputStream(BufferedOutputStream(sock.outputStream))
        val inp = DataInputStream(BufferedInputStream(sock.inputStream))

        out.writeByte(ProtocolConstants.STREAM_CONTROL.toInt())
        FrameCodec.writeControlMessage(
            out,
            ControlMessage.Hello(
                HelloPayload(
                    deviceId = idB.deviceId,
                    deviceName = "raw-client",
                    deviceType = DeviceType.LINUX,
                    protocolVersion = ProtocolConstants.PROTOCOL_VERSION,
                    tcpPort = 55555,
                    certFingerprint = idB.certFingerprint,
                ),
            ),
        )
        val hello = FrameCodec.readControlMessage(inp)
        assertTrue(hello is ControlMessage.Hello)

        FrameCodec.writeControlMessage(
            out,
            ControlMessage.BatteryStatus(BatteryStatusPayload(level = 50, isCharging = false, isPresent = true)),
        )
        val err1 = FrameCodec.readControlMessage(inp) as ControlMessage.Error
        assertEquals("UNAUTHENTICATED", err1.payload.code)

        FrameCodec.writeControlMessage(
            out,
            ControlMessage.FileOffer(
                FileOfferPayload(
                    transferId = "t1",
                    items = listOf(FileOfferItem("f1", "x.txt", 5L)),
                ),
            ),
        )
        val err2 = FrameCodec.readControlMessage(inp) as ControlMessage.Error
        assertEquals("UNAUTHENTICATED", err2.payload.code)

        FrameCodec.writeControlMessage(out, ControlMessage.TextMessage(TextMessagePayload("m1", "hi")))
        val err3 = FrameCodec.readControlMessage(inp) as ControlMessage.Error
        assertEquals("UNAUTHENTICATED", err3.payload.code)
        assertTrue(mgrA.listMessages().isEmpty())

        FrameCodec.writeControlMessage(
            out,
            ControlMessage.ShareUrl(ShareUrlPayload("s1", "https://example.com", "Example")),
        )
        val err4 = FrameCodec.readControlMessage(inp) as ControlMessage.Error
        assertEquals("UNAUTHENTICATED", err4.payload.code)

        FrameCodec.writeControlMessage(
            out,
            ControlMessage.CapabilitiesUpdated(
                CapabilitiesUpdatedPayload(listOf("files"), FormFactor.TABLET),
            ),
        )
        val err5 = FrameCodec.readControlMessage(inp) as ControlMessage.Error
        assertEquals("UNAUTHENTICATED", err5.payload.code)

        sock.close()
        mgrA.shutdown()
    }

    @Test
    fun pairingReconnectWithoutDiscoveryAndUnpairing() = runBlocking {
        val dirA = tmp.newFolder("pair_a")
        val dirB = tmp.newFolder("pair_b")
        val batB = StaticBatteryProvider(BatteryState(level = 77, isCharging = true, isPresent = true))
        val mgrA = createManager(dirA, "node-a")
        val mgrB = createManager(dirB, "node-b", batB)
        mgrA.start()
        mgrB.start()

        val infoA = mgrA.localInfo()
        val infoB = mgrB.localInfo()

        val pairReqWait = launch {
            val req = waitForEvent<ArmadaEvent.PairingRequested>(mgrB)
            assertEquals(infoA.deviceId, req.deviceId)
            mgrB.approvePair(infoA.deviceId)
        }
        val pairedWait = launch {
            waitForEvent<ArmadaEvent.Paired>(mgrA)
        }
        val batWait = launch {
            val evt = waitForEvent<ArmadaEvent.BatteryUpdated>(mgrA)
            assertEquals(77, evt.battery.level)
            assertTrue(evt.battery.isCharging)
        }

        val (peerId, sas) = mgrA.requestPairByAddress(HostPort("127.0.0.1", infoB.tcpPort))
        assertEquals(infoB.deviceId, peerId)
        assertEquals(9, sas.length)

        pairReqWait.join()
        pairedWait.join()
        batWait.join()

        // Shutdown B and wait for A to enter RECONNECTING
        val reconnectingJob = launch {
            waitForEvent<ArmadaEvent.PeerStateChanged>(mgrA) { it.state == ConnectionState.RECONNECTING }
        }
        mgrB.shutdown()
        reconnectingJob.join()

        // Restart B on SAME data dir & SAME port with UDP disabled -> A reconnects via remembered address!
        val dataDirB = File(dirB, "data")
        val dlDirB = File(dirB, "downloads")
        val mgrB2 = ArmadaManager(
            config = testConfig("node-b").copy(tcpPort = infoB.tcpPort),
            identityStore = FileIdentityStore(dataDirB),
            pairedStore = AtomicFilePairedDeviceStore(dataDirB),
            outputSink = DirectoryFileOutputSink(dlDirB),
            batteryProvider = batB,
        )
        val reauthJob = launch {
            waitForEvent<ArmadaEvent.PeerStateChanged>(mgrA) { it.state == ConnectionState.CONNECTED_AUTHENTICATED }
        }
        mgrB2.start()
        reauthJob.join()

        // Unpair
        val unpairWait = launch {
            waitForEvent<ArmadaEvent.Unpaired>(mgrB2)
        }
        mgrA.unpairDevice(infoB.deviceId)
        unpairWait.join()
        assertTrue(mgrA.listPeers().none { it.paired })
        assertTrue(mgrB2.listPeers().none { it.paired })

        mgrA.shutdown()
        mgrB2.shutdown()
    }

    @Test
    fun textMessageProtocolRoundTripAndValidation() {
        val msg = ControlMessage.TextMessage(TextMessagePayload("id-1", "héllo \u2603"))
        assertEquals("text_message", msg.msgType)
        assertTrue(msg.requiresAuthentication)
        val env = msg.toEnvelope()
        assertEquals("text_message", env.type)
        assertEquals("id-1", (env.payload as kotlinx.serialization.json.JsonObject)["message_id"]!!.toString().trim('"'))
        val baos = ByteArrayOutputStream()
        FrameCodec.writeControlMessage(DataOutputStream(baos), msg)
        val decoded = FrameCodec.readControlMessage(DataInputStream(ByteArrayInputStream(baos.toByteArray())))
        assertEquals(msg, decoded)

        assertFalse(isValidMessageText(""))
        assertTrue(isValidMessageText("a"))
        assertTrue(isValidMessageText("a".repeat(ProtocolConstants.MAX_TEXT_MESSAGE_BYTES)))
        assertFalse(isValidMessageText("a".repeat(ProtocolConstants.MAX_TEXT_MESSAGE_BYTES + 1)))
        // 3-byte chars: 5462 * 3 = 16386 bytes > limit although only 5462 chars
        assertFalse(isValidMessageText("\u2603".repeat(5462)))
        assertTrue(isValidMessageText("\u2603".repeat(5461)))
    }

    private suspend fun pairManagers(mgrA: ArmadaManager, mgrB: ArmadaManager) = kotlinx.coroutines.coroutineScope {
        val infoA = mgrA.localInfo()
        val infoB = mgrB.localInfo()
        val approve = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrB)
            mgrB.approvePair(infoA.deviceId)
        }
        val pairedA = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PeerStateChanged>(mgrA) {
                it.deviceId == infoB.deviceId && it.state == ConnectionState.CONNECTED_AUTHENTICATED
            }
        }
        val pairedB = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PeerStateChanged>(mgrB) {
                it.deviceId == infoA.deviceId && it.state == ConnectionState.CONNECTED_AUTHENTICATED
            }
        }
        mgrA.requestPairByAddress(HostPort("127.0.0.1", infoB.tcpPort))
        approve.join()
        pairedA.join()
        pairedB.join()
    }

    @Test
    fun textMessagesSendReceiveHistoryAndValidation() = runBlocking {
        val mgrA = createManager(tmp.newFolder("msg_a"), "node-a")
        val mgrB = createManager(tmp.newFolder("msg_b"), "node-b")
        mgrA.start()
        mgrB.start()
        val infoA = mgrA.localInfo()
        val infoB = mgrB.localInfo()

        // Not paired yet
        var notPaired = false
        try {
            mgrA.sendMessage(infoB.deviceId, "too early")
        } catch (_: IllegalStateException) {
            notPaired = true
        }
        assertTrue(notPaired)

        pairManagers(mgrA, mgrB)

        for (bad in listOf("", "x".repeat(ProtocolConstants.MAX_TEXT_MESSAGE_BYTES + 1))) {
            var threw = false
            try {
                mgrA.sendMessage(infoB.deviceId, bad)
            } catch (_: IllegalArgumentException) {
                threw = true
            }
            assertTrue(threw)
        }
        assertTrue(mgrA.listMessages().isEmpty())

        val recvJob = launch(start = CoroutineStart.UNDISPATCHED) { waitForEvent<ArmadaEvent.MessageReceived>(mgrB) }
        val sentJob = launch(start = CoroutineStart.UNDISPATCHED) { waitForEvent<ArmadaEvent.MessageSent>(mgrA) }
        val sent = mgrA.sendMessage(infoB.deviceId, "hello \u2603 from A")
        recvJob.join()
        sentJob.join()
        assertEquals(MessageDirection.OUTGOING, sent.direction)
        assertEquals(infoB.deviceId, sent.deviceId)
        val got = mgrB.listMessages(infoA.deviceId).single()
        assertEquals(MessageDirection.INCOMING, got.direction)
        assertEquals(sent.id, got.id)
        assertEquals("hello \u2603 from A", got.text)
        assertEquals(infoA.deviceId, got.deviceId)
        assertTrue(mgrB.listMessages("nobody").isEmpty())
        assertEquals(got, mgrB.snapshot.value.messages.single())

        // History is bounded to the most recent 200 records.
        for (i in 1..210) mgrA.sendMessage(infoB.deviceId, "msg $i")
        val hist = mgrA.listMessages()
        assertEquals(200, hist.size)
        assertEquals("msg 210", hist.last().text)
        assertEquals("msg 11", hist.first().text)
        withTimeout(5000L) {
            while (mgrB.listMessages().last().text != "msg 210") delay(20)
        }
        assertEquals(200, mgrB.listMessages().size)

        mgrA.shutdown()
        mgrB.shutdown()
    }

    @Test
    fun invalidIncomingTextIsDroppedWithoutClosingConnection() = runBlocking {
        val dirA = tmp.newFolder("rawmsg_a")
        val dirB = tmp.newFolder("rawmsg_b")
        val mgrA = createManager(dirA, "node-a")
        mgrA.start()
        val infoA = mgrA.localInfo()

        val idB = FileIdentityStore(dirB).loadOrCreate()
        val sock = ArmadaTlsContext(idB).connect(InetSocketAddress("127.0.0.1", infoA.tcpPort))
        val out = DataOutputStream(BufferedOutputStream(sock.outputStream))
        val inp = DataInputStream(BufferedInputStream(sock.inputStream))
        out.writeByte(ProtocolConstants.STREAM_CONTROL.toInt())
        FrameCodec.writeControlMessage(
            out,
            ControlMessage.Hello(
                HelloPayload(idB.deviceId, "raw-client", DeviceType.LINUX, ProtocolConstants.PROTOCOL_VERSION, 55555, idB.certFingerprint),
            ),
        )
        assertTrue(FrameCodec.readControlMessage(inp) is ControlMessage.Hello)

        val reqWait = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrA)
            mgrA.approvePair(idB.deviceId)
        }
        withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(
                out,
                ControlMessage.PairRequest(
                    PairRequestPayload(
                        idB.deviceId, "raw-client", DeviceType.LINUX, idB.certFingerprint,
                        computeSas(idB.certFingerprint, infoA.certFingerprint),
                    ),
                ),
            )
        }
        reqWait.join()
        // Drain until pair_response accepted.
        withContext(Dispatchers.IO) {
            while (true) {
                val m = FrameCodec.readControlMessage(inp)
                if (m is ControlMessage.PairResponse) {
                    assertTrue(m.payload.accepted)
                    break
                }
            }
        }

        val recv = launch(start = CoroutineStart.UNDISPATCHED) { waitForEvent<ArmadaEvent.MessageReceived>(mgrA) }
        withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(out, ControlMessage.TextMessage(TextMessagePayload("bad-1", "")))
            FrameCodec.writeControlMessage(
                out,
                ControlMessage.TextMessage(TextMessagePayload("bad-2", "y".repeat(ProtocolConstants.MAX_TEXT_MESSAGE_BYTES + 1))),
            )
            FrameCodec.writeControlMessage(out, ControlMessage.TextMessage(TextMessagePayload("good-1", "still here")))
        }
        recv.join()
        val msgs = mgrA.listMessages(idB.deviceId)
        assertEquals(listOf("good-1"), msgs.map { it.id })
        assertEquals("still here", msgs.single().text)
        assertEquals(ConnectionState.CONNECTED_AUTHENTICATED, mgrA.listPeers().first { it.deviceId == idB.deviceId }.state)

        sock.close()
        mgrA.shutdown()
    }

    @Test
    fun messageStoreBoundsRuntimeSwitchingAndDeviceRename() = runBlocking {
        val mem1000 = InMemoryMessageStore(PERSISTENT_MAX_MESSAGES)
        for (i in 0..1004) {
            mem1000.append(
                MessageRecord(
                    id = "m-$i",
                    deviceId = if (i % 2 == 0) "a" else "b",
                    direction = MessageDirection.INCOMING,
                    text = "snippet $i",
                    timestampMs = 1_700_000_000_000L + i,
                ),
            )
        }
        val all = mem1000.list()
        assertEquals(PERSISTENT_MAX_MESSAGES, all.size)
        assertEquals("m-5", all.first().id)
        assertEquals("m-1004", all.last().id)
        assertEquals(500, mem1000.list("a").size)

        // Custom persistent MessageStore backing ArmadaManager
        val backing = mutableListOf<MessageRecord>()
        val customStore = object : MessageStore {
            override suspend fun append(record: MessageRecord) {
                backing.add(record)
            }
            override suspend fun list(deviceId: String?): List<MessageRecord> =
                if (deviceId == null) backing.toList() else backing.filter { it.deviceId == deviceId }
            override suspend fun clear() {
                backing.clear()
            }
        }
        backing.add(MessageRecord("pre-1", "peer-x", MessageDirection.INCOMING, "saved", 100L))

        val mgrA = createManager(tmp.newFolder("cfg_a"), "node-a")
        val mgrB = createManager(tmp.newFolder("cfg_b"), "node-b")
        mgrA.start()
        mgrB.start()
        val infoB = mgrB.localInfo()

        mgrA.setDeviceName("renamed-a")
        assertEquals("renamed-a", mgrA.localInfo().deviceName)

        mgrA.setMessageStore(customStore)
        assertEquals(listOf("pre-1"), mgrA.snapshot.value.messages.map { it.id })

        pairManagers(mgrA, mgrB)
        val sent = mgrA.sendMessage(infoB.deviceId, "stored in custom store")
        assertEquals(listOf("pre-1", sent.id), backing.map { it.id })
        assertEquals(2, mgrA.listMessages().size)

        mgrA.clearMessages()
        assertTrue(backing.isEmpty())
        assertTrue(mgrA.snapshot.value.messages.isEmpty())

        mgrA.shutdown()
        mgrB.shutdown()
    }

    @Test
    fun keyMismatchRejectsSpoofedPeer() = runBlocking {
        val dirA = tmp.newFolder("km_a")
        val dirB = tmp.newFolder("km_b")
        val mgrA = createManager(dirA, "node-a")
        val mgrB = createManager(dirB, "node-b")
        mgrA.start()
        mgrB.start()

        val infoA = mgrA.localInfo()
        val infoB = mgrB.localInfo()

        val pairApprove = launch {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrB)
            mgrB.approvePair(infoA.deviceId)
        }
        val pairedA = launch { waitForEvent<ArmadaEvent.Paired>(mgrA) }
        mgrA.requestPairByAddress(HostPort("127.0.0.1", infoB.tcpPort))
        pairApprove.join()
        pairedA.join()
        mgrB.shutdown()

        // Delete cert.pem & key.pem while preserving identity.json (same device_id, different key)
        File(dirB, "data/cert.pem").delete()
        File(dirB, "data/key.pem").delete()
        val mgrBSpoof = createManager(dirB, "node-b-spoof")
        mgrBSpoof.start()

        val secErrJob = launch {
            val evt = waitForEvent<ArmadaEvent.SecurityError>(mgrA)
            assertEquals("KEY_MISMATCH", evt.code)
        }
        runCatching {
            mgrA.connectByAddress(HostPort("127.0.0.1", mgrBSpoof.localInfo().tcpPort))
        }
        secErrJob.join()

        mgrA.shutdown()
        mgrBSpoof.shutdown()
    }

    @Test
    fun multifileStreamingAndCancellation() = runBlocking {
        val dirA = tmp.newFolder("xfer_a")
        val dirB = tmp.newFolder("xfer_b")
        val srcDir = tmp.newFolder("xfer_src")
        val mgrA = createManager(dirA, "node-a")
        val mgrB = createManager(dirB, "node-b")
        mgrA.start()
        mgrB.start()

        val infoA = mgrA.localInfo()
        val infoB = mgrB.localInfo()

        val approve = launch {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrB)
            mgrB.approvePair(infoA.deviceId)
        }
        val paired = launch { waitForEvent<ArmadaEvent.Paired>(mgrA) }
        mgrA.requestPairByAddress(HostPort("127.0.0.1", infoB.tcpPort))
        approve.join()
        paired.join()

        val f1 = File(srcDir, "hello.txt").apply { writeText("Hello Kotlin Armada!") }
        val blobBytes = ByteArray(2 * 1024 * 1024) { idx -> ((idx * 31) % 251).toByte() }
        val f2 = File(srcDir, "blob.bin").apply { writeBytes(blobBytes) }

        val sha1 = sha256Hex("Hello Kotlin Armada!".toByteArray())
        val sha2 = sha256Hex(blobBytes)

        val doneB = launch {
            waitForEvent<ArmadaEvent.TransferCompleted>(mgrB, timeoutMs = 15_000L)
        }
        val doneA = launch {
            waitForEvent<ArmadaEvent.TransferCompleted>(mgrA, timeoutMs = 15_000L)
        }
        mgrA.sendFiles(infoB.deviceId, listOf(LocalFileInputSource(f1), LocalFileInputSource(f2)))
        doneB.join()
        doneA.join()

        assertEquals(sha1, sha256Hex(File(dirB, "downloads/hello.txt").readBytes()))
        assertEquals(sha2, sha256Hex(File(dirB, "downloads/blob.bin").readBytes()))

        // Cancellation test with 24 MiB file
        val huge = File(srcDir, "huge.bin").apply { writeBytes(ByteArray(24 * 1024 * 1024) { 0x55 }) }
        val cancelWait = launch {
            waitForEvent<ArmadaEvent.TransferCancelled>(mgrB, timeoutMs = 10_000L)
        }
        val snap = mgrA.sendFiles(infoB.deviceId, listOf(LocalFileInputSource(huge)))
        delay(30)
        mgrA.cancelTransfer(snap.transferId)
        cancelWait.join()

        delay(150)
        val leftovers = File(dirB, "downloads").listFiles()?.filter { it.name.endsWith(".armada.part") } ?: emptyList()
        assertTrue("found leftover .armada.part files: $leftovers", leftovers.isEmpty())
        assertEquals(ConnectionState.CONNECTED_AUTHENTICATED, mgrA.listPeers().first().state)

        mgrA.shutdown()
        mgrB.shutdown()
    }

    @Test
    fun udpDiscoveryLoopbackAndNetworkChange() = runBlocking {
        val dirA = tmp.newFolder("udp_a")
        val dirB = tmp.newFolder("udp_b")

        val mgrA = ArmadaManager(
            config = testConfig("udp-a").copy(enableUdp = true, udpPort = 0),
            identityStore = FileIdentityStore(File(dirA, "data")),
            pairedStore = AtomicFilePairedDeviceStore(File(dirA, "data")),
            outputSink = DirectoryFileOutputSink(File(dirA, "downloads")),
        )
        mgrA.start()
        val infoA = mgrA.localInfo()

        val mgrB = ArmadaManager(
            config = testConfig("udp-b").copy(
                enableUdp = true,
                udpPort = 0,
                udpUnicastTargets = listOf(HostPort("127.0.0.1", infoA.udpPort!!)),
            ),
            identityStore = FileIdentityStore(File(dirB, "data")),
            pairedStore = AtomicFilePairedDeviceStore(File(dirB, "data")),
            outputSink = DirectoryFileOutputSink(File(dirB, "downloads")),
        )

        val foundOnA = launch {
            waitForEvent<ArmadaEvent.DiscoveryFound>(mgrA)
        }
        val foundOnB = launch {
            waitForEvent<ArmadaEvent.DiscoveryFound>(mgrB)
        }
        mgrB.start()
        foundOnA.join()
        foundOnB.join()

        mgrA.onNetworkChanged()
        mgrB.onNetworkChanged()

        assertFalse(mgrA.localInfo().deviceId.isBlank())
        mgrA.shutdown()
        mgrB.shutdown()
    }

    @Test
    fun incomingTransferAbruptEofAndStallTimeoutFailCleanly() = runBlocking {
        val dirA = tmp.newFolder("inc_fail_a")
        val dirB = tmp.newFolder("inc_fail_b")
        val dataDirA = File(dirA, "data").apply { mkdirs() }
        val dlDirA = File(dirA, "downloads").apply { mkdirs() }
        val mgrA = ArmadaManager(
            config = testConfig("node-a").copy(
                heartbeatIntervalMs = 5_000L,
                transferIdleTimeoutMs = 400L,
            ),
            identityStore = FileIdentityStore(dataDirA),
            pairedStore = AtomicFilePairedDeviceStore(dataDirA),
            outputSink = DirectoryFileOutputSink(dlDirA),
        )
        mgrA.start()
        val infoA = mgrA.localInfo()

        val idB = FileIdentityStore(dirB).loadOrCreate()
        val tlsB = ArmadaTlsContext(idB)
        val ctrlSock = tlsB.connect(InetSocketAddress("127.0.0.1", infoA.tcpPort))
        val ctrlOut = DataOutputStream(BufferedOutputStream(ctrlSock.outputStream))
        val ctrlInp = DataInputStream(BufferedInputStream(ctrlSock.inputStream))

        ctrlOut.writeByte(ProtocolConstants.STREAM_CONTROL.toInt())
        FrameCodec.writeControlMessage(
            ctrlOut,
            ControlMessage.Hello(
                HelloPayload(
                    deviceId = idB.deviceId,
                    deviceName = "raw-sender",
                    deviceType = DeviceType.LINUX,
                    protocolVersion = ProtocolConstants.PROTOCOL_VERSION,
                    tcpPort = 55557,
                    certFingerprint = idB.certFingerprint,
                ),
            ),
        )
        assertTrue(FrameCodec.readControlMessage(ctrlInp) is ControlMessage.Hello)

        val sas = computeSas(idB.certFingerprint, infoA.certFingerprint)
        val pairJob = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrA)
            mgrA.approvePair(idB.deviceId)
        }
        withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(
                ctrlOut,
                ControlMessage.PairRequest(
                    PairRequestPayload(
                        deviceId = idB.deviceId,
                        deviceName = "raw-sender",
                        deviceType = DeviceType.LINUX,
                        certFingerprint = idB.certFingerprint,
                        verificationCode = sas,
                    ),
                ),
            )
        }
        pairJob.join()
        withContext(Dispatchers.IO) {
            while (true) {
                val m = FrameCodec.readControlMessage(ctrlInp)
                if (m is ControlMessage.PairResponse && m.payload.accepted) break
            }
        }

        // 1. Abrupt EOF mid-transfer
        val fail1Job = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.TransferFailed>(mgrA, timeoutMs = 3000L) {
                it.transfer.transferId == "t-eof"
            }
        }
        val chunk = ByteArray(65_536) { 0x11 }
        withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(
                ctrlOut,
                ControlMessage.FileOffer(
                    FileOfferPayload(
                        transferId = "t-eof",
                        items = listOf(FileOfferItem("f1", "partial_eof.bin", 1024L * 1024L)),
                    ),
                ),
            )
            var acc1: FileAcceptPayload? = null
            while (acc1 == null) {
                val m = FrameCodec.readControlMessage(ctrlInp)
                if (m is ControlMessage.FileAccept && m.payload.transferId == "t-eof") {
                    acc1 = m.payload
                }
            }
            val data1 = tlsB.connect(InetSocketAddress("127.0.0.1", infoA.tcpPort))
            val out1 = DataOutputStream(BufferedOutputStream(data1.outputStream))
            out1.writeByte(ProtocolConstants.STREAM_DATA.toInt())
            FrameCodec.writeJsonFrame(
                out1,
                DataStreamHeader(1, "t-eof", "f1", acc1.authToken!!),
            )
            out1.writeInt(chunk.size)
            out1.write(chunk)
            out1.flush()
            data1.close()
        }

        fail1Job.join()
        assertEquals(
            TransferStatus.FAILED,
            mgrA.snapshot.value.transfers.first { it.transferId == "t-eof" }.status,
        )
        val leftovers1 = dlDirA.listFiles()?.filter { it.name.endsWith(".armada.part") } ?: emptyList()
        assertTrue("leftover part files: $leftovers1", leftovers1.isEmpty())

        // 2. Stalled/half-open stream mid-transfer
        val fail2Job = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.TransferFailed>(mgrA, timeoutMs = 3000L) {
                it.transfer.transferId == "t-stall"
            }
        }
        val data2 = withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(
                ctrlOut,
                ControlMessage.FileOffer(
                    FileOfferPayload(
                        transferId = "t-stall",
                        items = listOf(FileOfferItem("f1", "partial_stall.bin", 1024L * 1024L)),
                    ),
                ),
            )
            var acc2: FileAcceptPayload? = null
            while (acc2 == null) {
                val m = FrameCodec.readControlMessage(ctrlInp)
                if (m is ControlMessage.FileAccept && m.payload.transferId == "t-stall") {
                    acc2 = m.payload
                }
            }
            val sock = tlsB.connect(InetSocketAddress("127.0.0.1", infoA.tcpPort))
            val out2 = DataOutputStream(BufferedOutputStream(sock.outputStream))
            out2.writeByte(ProtocolConstants.STREAM_DATA.toInt())
            FrameCodec.writeJsonFrame(
                out2,
                DataStreamHeader(1, "t-stall", "f1", acc2.authToken!!),
            )
            out2.writeInt(chunk.size)
            out2.write(chunk)
            out2.flush()
            sock
        }

        // Hold data2 open without closing or sending more data
        fail2Job.join()
        assertEquals(
            TransferStatus.FAILED,
            mgrA.snapshot.value.transfers.first { it.transferId == "t-stall" }.status,
        )
        val leftovers2 = dlDirA.listFiles()?.filter { it.name.endsWith(".armada.part") } ?: emptyList()
        assertTrue("leftover part files: $leftovers2", leftovers2.isEmpty())

        runCatching { data2.close() }
        runCatching { ctrlSock.close() }
        mgrA.shutdown()
    }

    @Test
    fun outgoingTransferUpdatesSnapshotProgressAndTimesOutOnStalledAck() = runBlocking {
        val dirA = tmp.newFolder("out_fail_a")
        val dirB = tmp.newFolder("out_fail_b")
        val srcDir = tmp.newFolder("out_fail_src")
        val dataDirA = File(dirA, "data").apply { mkdirs() }
        val dlDirA = File(dirA, "downloads").apply { mkdirs() }

        val mgrA = ArmadaManager(
            config = testConfig("node-a").copy(
                heartbeatIntervalMs = 5_000L,
                transferIdleTimeoutMs = 400L,
            ),
            identityStore = FileIdentityStore(dataDirA),
            pairedStore = AtomicFilePairedDeviceStore(dataDirA),
            outputSink = DirectoryFileOutputSink(dlDirA),
        )
        mgrA.start()

        val idB = FileIdentityStore(dirB).loadOrCreate()
        val tlsB = ArmadaTlsContext(idB)
        val srv = tlsB.createServerSocket(0)
        val srvPort = srv.localPort
        val heldSockets = mutableListOf<javax.net.ssl.SSLSocket>()

        val srvJob = launch(Dispatchers.IO) {
            while (!srv.isClosed) {
                val sock = runCatching { srv.accept() as javax.net.ssl.SSLSocket }.getOrNull() ?: break
                launch(Dispatchers.IO) {
                    sock.startHandshake()
                    val inp = DataInputStream(BufferedInputStream(sock.inputStream))
                    val out = DataOutputStream(BufferedOutputStream(sock.outputStream))
                    val kind = inp.readByte()
                    if (kind == ProtocolConstants.STREAM_CONTROL) {
                        FrameCodec.writeControlMessage(
                            out,
                            ControlMessage.Hello(
                                HelloPayload(
                                    deviceId = idB.deviceId,
                                    deviceName = "mock-rx",
                                    deviceType = DeviceType.LINUX,
                                    protocolVersion = ProtocolConstants.PROTOCOL_VERSION,
                                    tcpPort = srvPort,
                                    certFingerprint = idB.certFingerprint,
                                ),
                            ),
                        )
                        FrameCodec.readControlMessage(inp)
                        while (!sock.isClosed) {
                            val m = runCatching { FrameCodec.readControlMessage(inp) }.getOrNull() ?: break
                            when (m) {
                                is ControlMessage.PairRequest -> {
                                    FrameCodec.writeControlMessage(
                                        out,
                                        ControlMessage.PairResponse(PairResponsePayload(accepted = true, reason = null)),
                                    )
                                }
                                is ControlMessage.FileOffer -> {
                                    FrameCodec.writeControlMessage(
                                        out,
                                        ControlMessage.FileAccept(
                                            FileAcceptPayload(
                                                transferId = m.payload.transferId,
                                                accepted = true,
                                                authToken = "mock-token",
                                                reason = null,
                                            ),
                                        ),
                                    )
                                }
                                else -> Unit
                            }
                        }
                    } else if (kind == ProtocolConstants.STREAM_DATA) {
                        FrameCodec.readJsonFrame<DataStreamHeader>(inp)
                        while (true) {
                            val len = inp.readInt()
                            if (len == 0) break
                            val buf = ByteArray(len)
                            inp.readFully(buf)
                        }
                        FrameCodec.readJsonFrame<DataStreamFooter>(inp)
                        // Intentionally do not write DataStreamAck and keep socket open
                        synchronized(heldSockets) { heldSockets.add(sock) }
                    }
                }
            }
        }

        val pairedWait = launch(start = CoroutineStart.UNDISPATCHED) { waitForEvent<ArmadaEvent.Paired>(mgrA) }
        mgrA.requestPairByAddress(HostPort("127.0.0.1", srvPort))
        pairedWait.join()

        val payload = File(srcDir, "payload.bin").apply { writeBytes(ByteArray(512 * 1024) { 0x33 }) }
        val sentSnap = mgrA.sendFiles(idB.deviceId, listOf(LocalFileInputSource(payload)))

        val progressObserved = withTimeout(3000L) {
            mgrA.snapshot.first { snap ->
                snap.transfers.any {
                    it.transferId == sentSnap.transferId &&
                        it.status == TransferStatus.IN_PROGRESS &&
                        it.bytesTransferred > 0L
                }
            }
        }
        assertTrue(progressObserved.transfers.any { it.transferId == sentSnap.transferId && it.bytesTransferred > 0L })

        waitForEvent<ArmadaEvent.TransferFailed>(mgrA, timeoutMs = 4000L) {
            it.transfer.transferId == sentSnap.transferId
        }
        assertEquals(
            TransferStatus.FAILED,
            mgrA.snapshot.value.transfers.first { it.transferId == sentSnap.transferId }.status,
        )

        srvJob.cancel()
        runCatching { srv.close() }
        synchronized(heldSockets) { heldSockets.forEach { runCatching { it.close() } } }
        mgrA.shutdown()
    }

    @Test
    fun smsProtocolRoundTripAndValidation() {
        val sampleMsg = SmsMessage(
            id = "m1",
            threadKey = "thread:42",
            senderName = "Alice",
            senderAddress = "+15551234567",
            isOutgoing = false,
            body = "Hello bold!",
            spans = listOf(SmsStyleSpan(start = 6, end = 10, style = SmsStyleKind.BOLD)),
            attachments = listOf(SmsAttachmentInfo(partId = "p1", mimeType = "image/png", fileName = "pic.png", sizeBytes = 1024L)),
            timestampMs = 1_700_000_000_000L,
            transport = SmsTransport.RCS,
        )
        val messages = listOf(
            ControlMessage.SmsNotification(
                SmsNotificationPayload(
                    notificationKey = "nk1",
                    threadKey = "thread:42",
                    senderName = "Alice",
                    senderAddress = "+15551234567",
                    conversationTitle = "Alice",
                    addresses = listOf("+15551234567"),
                    isGroup = false,
                    body = "Hello bold!",
                    spans = sampleMsg.spans,
                    attachments = sampleMsg.attachments,
                    timestampMs = 1_700_000_000_000L,
                    transport = SmsTransport.RCS,
                    avatarHash = "deadbeef",
                    canReply = true,
                    replyKey = "rk1",
                    recentMessages = listOf(sampleMsg),
                ),
            ),
            ControlMessage.SmsNotificationDismissed(SmsNotificationDismissedPayload("nk1", "thread:42")),
            ControlMessage.SmsReply(SmsReplyPayload("req1", "thread:42", "rk1", listOf("+15551234567"), "Hi!")),
            ControlMessage.SmsReplyResult(SmsReplyResultPayload("req1", "thread:42", true, null, SmsTransport.RCS, sampleMsg)),
            ControlMessage.SmsConversationsRequest(SmsConversationsRequestPayload("req2", 50)),
            ControlMessage.SmsConversationsResponse(
                SmsConversationsResponsePayload(
                    requestId = "req2",
                    conversations = listOf(
                        SmsConversationSummary(
                            threadKey = "thread:42",
                            title = "Alice",
                            addresses = listOf("+15551234567"),
                            isGroup = false,
                            lastMessagePreview = "Hello bold!",
                            lastTimestampMs = 1_700_000_000_000L,
                            unreadCount = 1,
                            transport = SmsTransport.RCS,
                            avatarHash = "deadbeef",
                            canReply = true,
                            replyKey = "rk1",
                        ),
                    ),
                    hasSmsHistoryPermission = true,
                    hasSendSmsPermission = true,
                    hasNotificationAccess = true,
                ),
            ),
            ControlMessage.SmsMessagesRequest(SmsMessagesRequestPayload("req3", "thread:42", 50, null)),
            ControlMessage.SmsMessagesResponse(SmsMessagesResponsePayload("req3", "thread:42", listOf(sampleMsg), false)),
        )

        for (msg in messages) {
            assertTrue(msg.requiresAuthentication)
            val baos = ByteArrayOutputStream()
            FrameCodec.writeControlMessage(DataOutputStream(baos), msg)
            val decoded = FrameCodec.readControlMessage(DataInputStream(ByteArrayInputStream(baos.toByteArray())))
            assertEquals(msg, decoded)
        }

        assertFalse(isValidSmsReplyText(""))
        assertFalse(isValidSmsReplyText("   \n"))
        assertTrue(isValidSmsReplyText("Hi"))
        assertFalse(isValidSmsReplyText("x".repeat(ProtocolConstants.MAX_TEXT_MESSAGE_BYTES + 1)))
    }

    @Test
    fun staleUnpairedUdpPeerEvictedAfterTimeout() = runBlocking {
        val mgrA = createManager(tmp.newFolder("udp_stale_a"), "node-a") {
            it.copy(
                enableUdp = true,
                udpPort = 0,
                udpBroadcastIntervalMs = 10_000L,
                discoveryStaleTimeoutMs = 350L,
                mdnsLostGraceMs = 100L,
            )
        }
        mgrA.start()
        val infoA = mgrA.localInfo()
        val udpPortA = infoA.udpPort!!

        val mgrB = createManager(tmp.newFolder("udp_stale_b"), "node-b") {
            it.copy(
                enableUdp = true,
                udpPort = 0,
                udpBroadcastIntervalMs = 10_000L,
                udpUnicastTargets = listOf(HostPort("127.0.0.1", udpPortA)),
            )
        }
        val foundJob = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.DiscoveryFound>(mgrA) { it.source == DiscoverySource.UDP }
        }
        mgrB.start()
        val infoB = mgrB.localInfo()
        foundJob.join()

        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == infoB.deviceId } }
        }

        val lostJob = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.DiscoveryLost>(mgrA) { it.deviceId == infoB.deviceId }
        }
        mgrB.shutdown()
        lostJob.join()

        assertTrue(mgrA.listPeers().none { it.deviceId == infoB.deviceId })
        mgrA.shutdown()
    }

    @Test
    fun mdnsLostGracePreventsFlickerAndEvictsDeadPeer() = runBlocking {
        val fakeMdns = FakeMdnsProvider()
        val mgrA = createManager(
            tmp.newFolder("mdns_grace_a"),
            "node-a",
            mdnsProvider = fakeMdns,
        ) {
            it.copy(discoveryStaleTimeoutMs = 2_000L, mdnsLostGraceMs = 180L)
        }
        mgrA.start()

        val peer1Addr = HostPort("10.0.0.10", 51716)
        fakeMdns.emitFound("peer-1", "laptop", peer1Addr)
        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == "peer-1" } }
        }

        // Transient mDNS TTL flicker within grace must NOT evict peer-1
        fakeMdns.emitLost("peer-1")
        delay(40L)
        fakeMdns.emitFound("peer-1", "laptop", peer1Addr)
        delay(230L)
        assertTrue(mgrA.listPeers().any { it.deviceId == "peer-1" })

        // Permanent Lost evicts after grace expires
        fakeMdns.emitLost("peer-1")
        withTimeout(3000L) {
            mgrA.snapshot.first { snap -> snap.peers.none { it.deviceId == "peer-1" } }
        }

        // Manual refresh that does not re-announce an mDNS peer evicts it after grace
        fakeMdns.emitFound("peer-2", "old-laptop", HostPort("10.0.0.11", 51716))
        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == "peer-2" } }
        }
        mgrA.triggerDiscovery()
        withTimeout(3000L) {
            mgrA.snapshot.first { snap -> snap.peers.none { it.deviceId == "peer-2" } }
        }

        mgrA.shutdown()
    }

    @Test
    fun unpairDeadPeerRemovesItFromNearbyDevices() = runBlocking {
        val fakeMdns = FakeMdnsProvider()
        val mgrA = createManager(
            tmp.newFolder("unpair_dead_a"),
            "node-a",
            mdnsProvider = fakeMdns,
        )
        val mgrB = createManager(tmp.newFolder("unpair_dead_b"), "node-b")
        mgrA.start()
        mgrB.start()
        val infoB = mgrB.localInfo()

        pairManagers(mgrA, mgrB)
        mgrB.shutdown()

        mgrA.unpairDevice(infoB.deviceId)
        assertTrue(mgrA.listPeers().isEmpty())

        // Now verify a freshly discovered peer remains in Nearby Devices after unpairing
        val mgrC = createManager(tmp.newFolder("unpair_live_c"), "node-c")
        mgrC.start()
        val infoC = mgrC.localInfo()
        fakeMdns.emitFound(infoC.deviceId, "node-c", HostPort("127.0.0.1", infoC.tcpPort))
        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == infoC.deviceId } }
        }

        val approveC = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrC)
            mgrC.approvePair(mgrA.localInfo().deviceId)
        }
        val pairedC = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.Paired>(mgrA) { it.deviceId == infoC.deviceId }
        }
        mgrA.requestPair(infoC.deviceId)
        approveC.join()
        pairedC.join()

        mgrA.unpairDevice(infoC.deviceId)
        val remaining = mgrA.listPeers()
        assertEquals(1, remaining.size)
        assertEquals(infoC.deviceId, remaining[0].deviceId)
        assertFalse(remaining[0].paired)

        mgrA.shutdown()
        mgrC.shutdown()
    }

    @Test
    fun endpointTakeoverEvictsStaleUnpairedPeerAndProtectsActiveConn() = runBlocking {
        val fakeMdns = FakeMdnsProvider()
        val mgrA = createManager(
            tmp.newFolder("takeover_a"),
            "node-a",
            mdnsProvider = fakeMdns,
        )
        val mgrB = createManager(tmp.newFolder("takeover_b"), "node-b")
        mgrA.start()
        mgrB.start()
        val infoB = mgrB.localInfo()

        // Same ip:port takeover evicts stale-id immediately
        fakeMdns.emitFound("stale-id", "laughingman", HostPort("10.0.0.142", 51716))
        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == "stale-id" } }
        }

        val lostStale = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.DiscoveryLost>(mgrA) { it.deviceId == "stale-id" }
        }
        fakeMdns.emitFound("live-id", "laughingman", HostPort("10.0.0.142", 51716))
        lostStale.join()
        withTimeout(2000L) {
            mgrA.snapshot.first { snap ->
                snap.peers.none { it.deviceId == "stale-id" } &&
                    snap.peers.any { it.deviceId == "live-id" }
            }
        }

        // Distinct port at same IP must not evict live-id
        fakeMdns.emitFound("other-port-id", "other-service", HostPort("10.0.0.142", 51717))
        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == "other-port-id" } }
        }
        assertTrue(mgrA.listPeers().any { it.deviceId == "live-id" })

        // Paired peer with active connection is never evicted and blocks stale unpaired discovery on same endpoint
        pairManagers(mgrA, mgrB)
        fakeMdns.emitFound("ghost-id", "ghost", HostPort("127.0.0.1", infoB.tcpPort))
        delay(150L)

        val peers = mgrA.listPeers()
        assertTrue(peers.none { it.deviceId == "ghost-id" })
        val bPeer = peers.first { it.deviceId == infoB.deviceId }
        assertTrue(bPeer.paired)
        assertEquals(ConnectionState.CONNECTED_AUTHENTICATED, bPeer.state)

        // Even if ghost-id was paired or another paired peer isn't removed: check unpaired peer takeover doesn't remove paired peer
        fakeMdns.emitFound("unpaired-overlap", "overlap", HostPort("127.0.0.1", 59999))
        withTimeout(2000L) {
            mgrA.snapshot.first { snap -> snap.peers.any { it.deviceId == "unpaired-overlap" } }
        }

        mgrA.shutdown()
        mgrB.shutdown()
    }

    @Test
    fun shareUrlProtocolRoundTripAndValidation() {
        val msg = ControlMessage.ShareUrl(ShareUrlPayload("s-1", "https://example.com/a?b=1&c=2", "Example"))
        assertEquals("share_url", msg.msgType)
        assertTrue(msg.requiresAuthentication)
        val env = msg.toEnvelope()
        assertEquals("share_url", env.type)
        val baos = ByteArrayOutputStream()
        FrameCodec.writeControlMessage(DataOutputStream(baos), msg)
        val decoded = FrameCodec.readControlMessage(DataInputStream(ByteArrayInputStream(baos.toByteArray())))
        assertEquals(msg, decoded)

        assertEquals(
            "https://example.com/path?a=1#frag",
            validateAndNormalizeShareUrl("https://example.com/path?a=1#frag"),
        )
        assertEquals(
            "http://Localhost:8080/test",
            validateAndNormalizeShareUrl("HTTP://Localhost:8080/test"),
        )
        assertEquals(
            "https://[::1]:8443/v6",
            validateAndNormalizeShareUrl("HTTPS://[::1]:8443/v6"),
        )
        assertEquals(
            "https://en.wikipedia.org/wiki/Kotlin_(programming_language)",
            validateAndNormalizeShareUrl("https://en.wikipedia.org/wiki/Kotlin_(programming_language)"),
        )

        for (bad in listOf(
            "",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/file",
            "mailto:user@example.com",
            "https://",
            "https:///path",
            "https://user@",
            "https://.",
            "https://..",
            "https://[::1",
            "https://[]/",
            "https://[zzzz]/",
            "https://example.com:0/foo",
            "https://example.com:99999/foo",
            "https://example.com:abc/foo",
            "https://example.com/has space",
            "https://example.com/\nnewline",
            "--help",
        )) {
            assertFalse("expected invalid URL: $bad", isValidShareUrl(bad))
        }

        val maxUrl = "https://example.com/" + "a".repeat(ProtocolConstants.MAX_SHARE_URL_BYTES - "https://example.com/".length)
        assertTrue(isValidShareUrl(maxUrl))
        assertFalse(isValidShareUrl(maxUrl + "b"))

        assertEquals(null, normalizeShareTitle(null))
        assertEquals(null, normalizeShareTitle("   \t\n  "))
        assertEquals("Hello World", normalizeShareTitle("  Hello\n\tWorld \u0007 "))
        val longTitle = "x".repeat(ProtocolConstants.MAX_SHARE_TITLE_CHARS + 40)
        assertEquals(ProtocolConstants.MAX_SHARE_TITLE_CHARS, normalizeShareTitle(longTitle)!!.length)
    }

    @Test
    fun shareUrlSendReceiveAndInvalidWireDrop() = runBlocking {
        val mgrA = createManager(tmp.newFolder("url_a"), "node-a")
        val mgrB = createManager(tmp.newFolder("url_b"), "node-b")
        mgrA.start()
        mgrB.start()
        val infoA = mgrA.localInfo()
        val infoB = mgrB.localInfo()

        // Unpaired rejected
        assertTrue(runCatching { mgrA.shareUrl(infoB.deviceId, "https://example.com") }.isFailure)

        pairManagers(mgrA, mgrB)

        // Invalid URLs rejected locally
        assertTrue(runCatching { mgrA.shareUrl(infoB.deviceId, "file:///etc/passwd") }.isFailure)
        assertTrue(runCatching { mgrA.shareUrl(infoB.deviceId, "javascript:alert(1)") }.isFailure)

        var sentEvt: ArmadaEvent.UrlSent? = null
        var recvEvt: ArmadaEvent.UrlShared? = null
        val sentJob = launch(start = CoroutineStart.UNDISPATCHED) {
            sentEvt = waitForEvent<ArmadaEvent.UrlSent>(mgrA)
        }
        val recvJob = launch(start = CoroutineStart.UNDISPATCHED) {
            recvEvt = waitForEvent<ArmadaEvent.UrlShared>(mgrB)
        }
        val sent = mgrA.shareUrl(infoB.deviceId, "HTTPS://Example.org/news?id=1", "Breaking\nNews")
        assertEquals("https://Example.org/news?id=1", sent.url)
        assertEquals("Breaking News", sent.title)
        sentJob.join()
        recvJob.join()
        val received = requireNotNull(recvEvt)
        assertEquals(sent.shareId, requireNotNull(sentEvt).share.shareId)
        assertEquals(sent.shareId, received.share.shareId)
        assertEquals(infoA.deviceId, received.share.deviceId)
        assertEquals("https://Example.org/news?id=1", received.share.url)
        assertEquals("Breaking News", received.share.title)

        mgrA.shutdown()
        mgrB.shutdown()

        // Verify malformed incoming wire ShareUrl is dropped without disconnecting
        val dirSrv = tmp.newFolder("url_srv")
        val dirCli = tmp.newFolder("url_cli")
        val mgrSrv = createManager(dirSrv, "srv")
        mgrSrv.start()
        val infoSrv = mgrSrv.localInfo()
        val idCli = FileIdentityStore(dirCli).loadOrCreate()
        val sock = ArmadaTlsContext(idCli).connect(InetSocketAddress("127.0.0.1", infoSrv.tcpPort))
        val out = DataOutputStream(BufferedOutputStream(sock.outputStream))
        val inp = DataInputStream(BufferedInputStream(sock.inputStream))
        out.writeByte(ProtocolConstants.STREAM_CONTROL.toInt())
        FrameCodec.writeControlMessage(
            out,
            ControlMessage.Hello(
                HelloPayload(idCli.deviceId, "raw-peer", DeviceType.LINUX, ProtocolConstants.PROTOCOL_VERSION, 55557, idCli.certFingerprint),
            ),
        )
        assertTrue(FrameCodec.readControlMessage(inp) is ControlMessage.Hello)
        val reqWait = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.PairingRequested>(mgrSrv)
            mgrSrv.approvePair(idCli.deviceId)
        }
        withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(
                out,
                ControlMessage.PairRequest(
                    PairRequestPayload(
                        idCli.deviceId, "raw-peer", DeviceType.LINUX, idCli.certFingerprint,
                        computeSas(idCli.certFingerprint, infoSrv.certFingerprint),
                    ),
                ),
            )
        }
        reqWait.join()
        withContext(Dispatchers.IO) {
            while (true) {
                val m = FrameCodec.readControlMessage(inp)
                if (m is ControlMessage.PairResponse) {
                    assertTrue(m.payload.accepted)
                    break
                }
            }
        }

        val goodRecv = launch(start = CoroutineStart.UNDISPATCHED) {
            waitForEvent<ArmadaEvent.UrlShared>(mgrSrv) { it.share.shareId == "good-url-1" }
        }
        withContext(Dispatchers.IO) {
            FrameCodec.writeControlMessage(out, ControlMessage.ShareUrl(ShareUrlPayload("bad-1", "file:///etc/passwd", null)))
            FrameCodec.writeControlMessage(out, ControlMessage.ShareUrl(ShareUrlPayload("bad-2", "javascript:alert(1)", null)))
            FrameCodec.writeControlMessage(out, ControlMessage.ShareUrl(ShareUrlPayload("good-url-1", "https://example.org/ok", "  OK  ")))
        }
        goodRecv.join()
        assertEquals(ConnectionState.CONNECTED_AUTHENTICATED, mgrSrv.listPeers().first { it.deviceId == idCli.deviceId }.state)

        sock.close()
        mgrSrv.shutdown()
    }

    @Test
    fun tailscaleIpClassificationSortingAndResolve() = runBlocking {
        assertFalse(isTailscaleIpv4(requireNotNull(parseNumericIp("100.63.255.255"))))
        assertTrue(isTailscaleIpv4(requireNotNull(parseNumericIp("100.64.0.0"))))
        assertTrue(isTailscaleIpv4(requireNotNull(parseNumericIp("100.80.34.26"))))
        assertTrue(isTailscaleIpv4(requireNotNull(parseNumericIp("100.127.255.254"))))
        assertFalse(isTailscaleIpv4(requireNotNull(parseNumericIp("100.128.0.0"))))

        val dnsV4 = requireNotNull(parseNumericIp("100.100.100.100"))
        assertFalse(isTailscaleIp(dnsV4))
        assertTrue(isTailscaleDnsIp(dnsV4))

        val dnsV6 = requireNotNull(parseNumericIp("fd7a:115c:a1e0::53"))
        assertFalse(isTailscaleIp(dnsV6))
        assertTrue(isTailscaleDnsIp(dnsV6))

        val ulaV6 = requireNotNull(parseNumericIp("fd7a:115c:a1e0::1501:ed37"))
        assertTrue(isTailscaleIpv6(ulaV6))
        assertTrue(isTailscaleIp(ulaV6))
        assertTrue(isTailscaleHost("fd7a:115c:a1e0::1501:ed37"))
        assertFalse(isTailscaleHost("192.168.1.10"))

        val lan1 = HostPort("192.168.1.10", 51716)
        val lan2 = HostPort("192.168.1.11", 51716)
        val ts1 = HostPort("100.70.189.105", 51716)
        val ts2 = HostPort("100.73.237.55", 51716)
        assertEquals(
            listOf(lan1, lan2, ts1, ts2),
            sortCandidateAddresses(
                discovered = listOf(ts1, lan1),
                known = listOf(lan1, lan2, ts1),
                tailscaleAddr = ts2,
                allowTailscale = true,
            ),
        )
        assertEquals(
            listOf(lan1, lan2),
            sortCandidateAddresses(
                discovered = listOf(ts1, lan1),
                known = listOf(lan1, lan2, ts1),
                tailscaleAddr = ts2,
                allowTailscale = false,
            ),
        )

        assertEquals(HostPort("100.80.34.26", 51716), resolveConnectTarget("100.80.34.26"))
        assertEquals(HostPort("100.80.34.26", 51800), resolveConnectTarget("100.80.34.26:51800"))
        val v6 = resolveConnectTarget("[fd7a:115c:a1e0::1]:51800")
        assertEquals(51800, v6.port)
        assertEquals(parseNumericIp("fd7a:115c:a1e0::1"), parseNumericIp(v6.host))
        assertTrue(runCatching { resolveConnectTarget("") }.isFailure)
    }

    @Test
    fun tailscaleHelloExchangeUdpProbeAndToggle() = runBlocking {
        val provB = StaticTailscaleProvider(
            TailscaleSnapshot(
                available = true,
                selfIp = "100.73.237.55",
                magicDnsSuffix = "ide-cherimoya.ts.net",
            ),
        )
        val mgrB = createManager(tmp.newFolder("ts_b"), "ts-b", tailscaleProvider = provB) {
            it.copy(enableUdp = true, udpBroadcastIntervalMs = 60_000L, enableTailscale = true)
        }
        mgrB.start()
        val infoB = mgrB.localInfo()
        val udpB = requireNotNull(infoB.udpPort)

        val provA = StaticTailscaleProvider(TailscaleSnapshot())
        val mgrA = createManager(tmp.newFolder("ts_a"), "ts-a", tailscaleProvider = provA) {
            it.copy(
                enableUdp = true,
                udpBroadcastIntervalMs = 60_000L,
                enableTailscale = true,
                tailscaleProbeIntervalMs = 150L,
                tailscalePollIntervalMs = 150L,
            )
        }
        mgrA.start()
        try {
            val statusUpJob = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.TailscaleStatusChanged>(mgrA) {
                    it.status.enabled && it.status.available && it.status.selfIp == "100.80.34.26"
                }
            }
            val foundJob = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.DiscoveryFound>(mgrA) {
                    it.deviceId == infoB.deviceId && it.source == DiscoverySource.TAILSCALE
                }
            }

            provA.set(
                TailscaleSnapshot(
                    available = true,
                    selfIp = "100.80.34.26",
                    magicDnsSuffix = "ide-cherimoya.ts.net",
                    peers = listOf(TailscalePeer("100.73.237.55", "ts-b", online = true)),
                    probeTargets = listOf(HostPort("127.0.0.1", udpB)),
                ),
            )
            statusUpJob.join()
            foundJob.join()

            pairManagers(mgrA, mgrB)
            val infoA = mgrA.localInfo()

            val peerBonA = mgrA.listPeers().first { it.deviceId == infoB.deviceId }
            val peerAonB = mgrB.listPeers().first { it.deviceId == infoA.deviceId }
            assertEquals(ConnectionTransport.LAN, peerBonA.activeTransport)
            assertEquals(HostPort("100.73.237.55", infoB.tcpPort), peerBonA.tailscaleAddress)
            assertEquals(HostPort("100.80.34.26", infoA.tcpPort), peerAonB.tailscaleAddress)

            val offJob = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.TailscaleStatusChanged>(mgrA) {
                    !it.status.enabled && !it.status.available && it.status.selfIp == null
                }
            }
            mgrA.setTailscaleEnabled(false)
            offJob.join()
            assertFalse(mgrA.tailscaleStatus().enabled)
        } finally {
            mgrA.shutdown()
            mgrB.shutdown()
        }
    }

    @Test
    fun capabilitiesNormalizationFormFactorAndLegacyFallback() {
        val caps = normalizeCapabilities(
            listOf(" SMS ", "files", "share_url", "FILES", "bad token!", "", "messages", "a".repeat(40)),
        )
        assertEquals(listOf("files", "messages", "share_url", "sms"), caps)
        val capped = normalizeCapabilities((1..50).map { "cap_$it" })
        assertEquals(ProtocolConstants.MAX_CAPABILITIES_COUNT, capped.size)

        assertFalse(supportsSms(DeviceType.ANDROID, listOf("files", "messages", "share_url")))
        assertFalse(supportsSms(DeviceType.ANDROID, emptyList()))
        assertTrue(supportsSms(DeviceType.ANDROID, listOf("files", "sms")))
        assertTrue(supportsSms(DeviceType.ANDROID, null))
        assertFalse(supportsSms(DeviceType.LINUX, null))
        assertTrue(supportsSms(DeviceType.LINUX, listOf("sms")))

        assertEquals("files,sms", encodeMdnsCaps(listOf("sms", "files")))
        assertEquals(listOf("files", "sms"), parseMdnsCaps("sms, files, bad!"))
        assertTrue(parseMdnsCaps("").isEmpty())

        val rawHello = """
            {"device_id":"d1","device_name":"Watch","device_type":"android","protocol_version":1,"tcp_port":51716,"cert_fingerprint":"aa","form_factor":"watch"}
        """.trimIndent()
        val decodedHello = ArmadaJson.decodeFromString<HelloPayload>(rawHello)
        assertEquals(FormFactor.UNKNOWN, decodedHello.formFactor)
        assertEquals(null, decodedHello.formFactor?.normalizedOrNull())
        assertEquals(FormFactor.TABLET, FormFactor.fromWire(" Tablet "))
        assertEquals(null, FormFactor.fromWire("watch"))
    }

    @Test
    fun capabilitiesAndFormFactorDiscoveryPersistenceAndLiveUpdate() = runBlocking {
        val dirA = tmp.newFolder("cap_a")
        val dirB = tmp.newFolder("cap_b")

        val mgrA = createManager(dirA, "laptop-a") {
            it.copy(
                deviceType = DeviceType.LINUX,
                formFactor = FormFactor.LAPTOP,
                capabilities = listOf("files", "messages", "share_url"),
                enableUdp = true,
                udpBroadcastIntervalMs = 60_000L,
            )
        }
        mgrA.start()
        val infoA = mgrA.localInfo()
        val udpA = requireNotNull(infoA.udpPort)

        val mgrB = createManager(dirB, "tab-b") {
            it.copy(
                deviceType = DeviceType.ANDROID,
                formFactor = FormFactor.TABLET,
                capabilities = listOf("files", "messages", "share_url"),
                enableUdp = true,
                udpBroadcastIntervalMs = 60_000L,
                udpUnicastTargets = listOf(HostPort("127.0.0.1", udpA)),
            )
        }
        val discJob = launch(start = CoroutineStart.UNDISPATCHED) {
            val evt = waitForEvent<ArmadaEvent.DiscoveryFound>(mgrA) { it.deviceType == DeviceType.ANDROID }
            assertEquals(listOf("files", "messages", "share_url"), evt.capabilities)
            assertEquals(FormFactor.TABLET, evt.formFactor)
        }
        mgrB.start()
        val infoB = mgrB.localInfo()
        try {
            discJob.join()
            pairManagers(mgrA, mgrB)

            val bOnA = mgrA.listPeers().first { it.deviceId == infoB.deviceId }
            assertEquals(FormFactor.TABLET, bOnA.formFactor)
            assertFalse(bOnA.supportsSms())

            val capJob = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.CapabilitiesUpdated>(mgrA) {
                    it.deviceId == infoB.deviceId && it.capabilities.contains("sms")
                }
            }
            mgrB.setCapabilities(listOf("files", "messages", "share_url", "sms"))
            capJob.join()

            val bUpdated = mgrA.listPeers().first { it.deviceId == infoB.deviceId }
            assertTrue(bUpdated.supportsSms())
        } finally {
            mgrB.shutdown()
            mgrA.shutdown()
        }

        // Restart mgrA while B is offline -> persisted metadata survives
        val mgrA2 = createManager(dirA, "laptop-a") {
            it.copy(deviceType = DeviceType.LINUX, formFactor = FormFactor.LAPTOP, enableUdp = false)
        }
        mgrA2.start()
        try {
            val persistedB = mgrA2.listPeers().first { it.deviceId == infoB.deviceId }
            assertEquals(FormFactor.TABLET, persistedB.formFactor)
            assertTrue(persistedB.supportsSms())
        } finally {
            mgrA2.shutdown()
        }
    }

    @Test
    fun legacyPeerCompatibilitySkipsCapUpdateAndFallsBackToDeviceType() = runBlocking {
        val dirA = tmp.newFolder("legacy_a")
        val dirB = tmp.newFolder("legacy_b")
        val mgrA = createManager(dirA, "node-a")
        mgrA.start()
        val infoA = mgrA.localInfo()

        val idB = FileIdentityStore(dirB).loadOrCreate()
        val tlsB = ArmadaTlsContext(idB)
        val sock = tlsB.connect(InetSocketAddress("127.0.0.1", infoA.tcpPort))
        val out = DataOutputStream(BufferedOutputStream(sock.outputStream))
        val inp = DataInputStream(BufferedInputStream(sock.inputStream))

        try {
            out.writeByte(ProtocolConstants.STREAM_CONTROL.toInt())
            FrameCodec.writeControlMessage(
                out,
                ControlMessage.Hello(
                    HelloPayload(
                        deviceId = idB.deviceId,
                        deviceName = "legacy-android",
                        deviceType = DeviceType.ANDROID,
                        protocolVersion = ProtocolConstants.PROTOCOL_VERSION,
                        tcpPort = 55561,
                        certFingerprint = idB.certFingerprint,
                        capabilities = null,
                        formFactor = null,
                    ),
                ),
            )
            assertTrue(FrameCodec.readControlMessage(inp) is ControlMessage.Hello)

            val sas = computeSas(idB.certFingerprint, infoA.certFingerprint)
            val reqWait = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.PairingRequested>(mgrA) { it.deviceId == idB.deviceId }
            }
            FrameCodec.writeControlMessage(
                out,
                ControlMessage.PairRequest(
                    PairRequestPayload(
                        deviceId = idB.deviceId,
                        deviceName = "legacy-android",
                        deviceType = DeviceType.ANDROID,
                        certFingerprint = idB.certFingerprint,
                        verificationCode = sas,
                    ),
                ),
            )
            reqWait.join()
            mgrA.approvePair(idB.deviceId)
            withTimeout(5000L) {
                while (true) {
                    val m = FrameCodec.readControlMessage(inp)
                    if (m is ControlMessage.PairResponse && m.payload.accepted) break
                }
            }

            val peer = mgrA.listPeers().first { it.deviceId == idB.deviceId }
            assertEquals(null, peer.capabilities)
            assertTrue(peer.supportsSms())

            // Must NOT send CapabilitiesUpdated or RelayPeers to legacy peer
            mgrA.setCapabilities(listOf("files"))
            mgrA.setAllowPeerRelay(false)
            mgrA.setAllowPeerRelay(true)
            FrameCodec.writeControlMessage(out, ControlMessage.Ping(PingPayload(42L, 1000L)))
            var gotPong = false
            withTimeout(3000L) {
                while (!gotPong) {
                    val m = FrameCodec.readControlMessage(inp)
                    assertFalse("CapabilitiesUpdated sent to legacy peer", m is ControlMessage.CapabilitiesUpdated)
                    assertFalse("RelayPeers sent to legacy peer", m is ControlMessage.RelayPeers)
                    if (m is ControlMessage.Pong && m.payload.seq == 42L) {
                        gotPong = true
                    }
                }
            }
            assertTrue(gotPong)
        } finally {
            runCatching { sock.close() }
            mgrA.shutdown()
        }
    }

    private suspend fun pairDirectly(a: ArmadaManager, b: ArmadaManager) {
        val infoA = a.localInfo()
        val infoB = b.localInfo()
        val waitReq = kotlinx.coroutines.CompletableDeferred<Unit>()
        val waitPairedA = kotlinx.coroutines.CompletableDeferred<Unit>()
        val waitPairedB = kotlinx.coroutines.CompletableDeferred<Unit>()
        val scope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO)
        val j1 = scope.launch {
            waitForEvent<ArmadaEvent.PairingRequested>(b) { it.deviceId == infoA.deviceId }
            waitReq.complete(Unit)
        }
        val j2 = scope.launch {
            waitForEvent<ArmadaEvent.Paired>(a) { it.deviceId == infoB.deviceId }
            waitPairedA.complete(Unit)
        }
        val j3 = scope.launch {
            waitForEvent<ArmadaEvent.Paired>(b) { it.deviceId == infoA.deviceId }
            waitPairedB.complete(Unit)
        }
        a.requestPairByAddress(HostPort("127.0.0.1", infoB.tcpPort))
        withTimeout(5000L) { waitReq.await() }
        b.approvePair(infoA.deviceId)
        withTimeout(5000L) {
            waitPairedA.await()
            waitPairedB.await()
        }
        j1.cancel(); j2.cancel(); j3.cancel()
    }

    @Test
    fun accessRoutePlannerAndValidationParity() {
        val paired = setOf("laptop", "geekom")
        val cfg = com.gammagamma.armada.store.PeerAccessConfig(
            accessMethods = listOf(
                com.gammagamma.armada.store.AccessMethod(
                    id = "",
                    kind = com.gammagamma.armada.store.AccessMethodKind.LAN,
                    label = " Home ",
                    address = "192.168.1.20:51716",
                    relayDeviceId = "ignored",
                    enabled = true,
                ),
                com.gammagamma.armada.store.AccessMethod(
                    id = "m-ts",
                    kind = com.gammagamma.armada.store.AccessMethodKind.TAILSCALE,
                    label = "TS",
                    address = "100.80.34.26:51716",
                    enabled = true,
                ),
                com.gammagamma.armada.store.AccessMethod(
                    id = "m-relay",
                    kind = com.gammagamma.armada.store.AccessMethodKind.RELAY,
                    label = "Laptop",
                    relayDeviceId = "laptop",
                    enabled = true,
                ),
            ),
            preferredAccessMethodId = "missing",
        ).normalizeAndValidate("phone", "geekom", paired)
        assertEquals(3, cfg.accessMethods.size)
        assertTrue(cfg.accessMethods[0].id.isNotBlank())
        assertEquals("Home", cfg.accessMethods[0].label)
        assertEquals(null, cfg.accessMethods[0].relayDeviceId)
        assertEquals(null, cfg.preferredAccessMethodId)

        val auto = com.gammagamma.armada.store.planConnectionRoutes(
            config = cfg,
            discovered = listOf(HostPort("192.168.1.10", 51716), HostPort("100.70.1.2", 51716)),
            known = emptyList(),
            tailscaleAddr = null,
            availableRelayPeers = listOf("laptop"),
            tailscaleAvailable = true,
            enableTailscaleGlobal = true,
        )
        assertEquals(
            listOf(
                com.gammagamma.armada.store.AUTO_LAN_ROUTE_ID,
                cfg.accessMethods[0].id,
                com.gammagamma.armada.store.AUTO_TAILSCALE_ROUTE_ID,
                "m-ts",
                "m-relay",
            ),
            auto.map { it.methodId },
        )

        val pinned = cfg.copy(preferredAccessMethodId = "m-relay")
        val plannedPinned = com.gammagamma.armada.store.planConnectionRoutes(
            config = pinned,
            discovered = listOf(HostPort("192.168.1.10", 51716)),
            known = emptyList(),
            tailscaleAddr = null,
            availableRelayPeers = listOf("laptop"),
            tailscaleAvailable = false,
            enableTailscaleGlobal = true,
        )
        assertEquals("m-relay", plannedPinned.first().methodId)
        assertFalse(
            com.gammagamma.armada.store.shouldAutoUpgrade(
                pinned,
                com.gammagamma.armada.tailscale.ConnectionTransport.RELAY,
                "m-relay",
                com.gammagamma.armada.tailscale.ConnectionTransport.LAN,
            ),
        )
        assertTrue(
            com.gammagamma.armada.store.shouldAutoUpgrade(
                cfg,
                com.gammagamma.armada.tailscale.ConnectionTransport.RELAY,
                "m-relay",
                com.gammagamma.armada.tailscale.ConnectionTransport.LAN,
            ),
        )
    }

    @Test
    fun peerRelayE2eMessagesBidirectionalTransfersAutoUpgradeAndRevocation() = runBlocking {
        val dirA = tmp.newFolder("relay_a")
        val dirR = tmp.newFolder("relay_r")
        val dirB = tmp.newFolder("relay_b")

        val mgrA = createManager(dirA, "phone-a") { it.copy(lanUpgradeCooldownMs = 50L) }
        val mgrR = createManager(dirR, "laptop-r")
        val mgrB = createManager(dirB, "geekom-b")
        mgrA.start()
        mgrR.start()
        mgrB.start()
        val infoA = mgrA.localInfo()
        val infoR = mgrR.localInfo()
        val infoB = mgrB.localInfo()

        pairDirectly(mgrA, mgrR)
        pairDirectly(mgrR, mgrB)
        pairDirectly(mgrA, mgrB)

        // Strip direct known_addresses between A and B to simulate traveling without direct reachability
        mgrA.shutdown()
        mgrB.shutdown()
        delay(100)

        fun stripKnown(dir: File, targetId: String) {
            val f = File(dir, "data/paired_devices.json")
            val text = f.readText(Charsets.UTF_8)
            val parsed = ArmadaJson.decodeFromString(
                kotlinx.serialization.json.JsonObject.serializer(),
                text,
            )
            val arr = parsed["devices"] as kotlinx.serialization.json.JsonArray
            val newArr = kotlinx.serialization.json.JsonArray(
                arr.map { el ->
                    val obj = el as kotlinx.serialization.json.JsonObject
                    val id = (obj["device_id"] as kotlinx.serialization.json.JsonPrimitive).content
                    if (id == targetId) {
                        kotlinx.serialization.json.JsonObject(
                            obj.toMutableMap().apply {
                                put("known_addresses", kotlinx.serialization.json.JsonArray(emptyList()))
                                put("tailscale_address", kotlinx.serialization.json.JsonNull)
                            },
                        )
                    } else {
                        obj
                    }
                },
            )
            val updated = kotlinx.serialization.json.JsonObject(
                parsed.toMutableMap().apply { put("devices", newArr) },
            )
            f.writeText(ArmadaJson.encodeToString(kotlinx.serialization.json.JsonObject.serializer(), updated))
        }
        stripKnown(dirA, infoB.deviceId)
        stripKnown(dirB, infoA.deviceId)

        val mgrB2 = createManager(dirB, "geekom-b") { it.copy(lanUpgradeCooldownMs = 50L) }
        val mgrA2 = createManager(dirA, "phone-a") { it.copy(lanUpgradeCooldownMs = 50L) }
        mgrB2.start()
        mgrA2.start()
        try {
            // Wait for A2 -> B2 relayed connection via R
            withTimeout(10_000L) {
                while (true) {
                    val p = mgrA2.listPeers().firstOrNull { it.deviceId == infoB.deviceId }
                    if (p != null &&
                        p.state == ConnectionState.CONNECTED_AUTHENTICATED &&
                        p.activeTransport == com.gammagamma.armada.tailscale.ConnectionTransport.RELAY &&
                        p.activeRelayDeviceId == infoR.deviceId
                    ) {
                        break
                    }
                    delay(50)
                }
            }

            // Verify B2 also sees A2 as relayed and did NOT poison knownAddresses
            withTimeout(5_000L) {
                while (true) {
                    val p = mgrB2.listPeers().firstOrNull { it.deviceId == infoA.deviceId }
                    if (p != null &&
                        p.state == ConnectionState.CONNECTED_AUTHENTICATED &&
                        p.activeTransport == com.gammagamma.armada.tailscale.ConnectionTransport.RELAY
                    ) {
                        break
                    }
                    delay(50)
                }
            }
            val peerAonB = mgrB2.listPeers().first { it.deviceId == infoA.deviceId }
            assertTrue("relay must not poison knownAddresses: ${peerAonB.knownAddresses}", peerAonB.knownAddresses.isEmpty())
            assertEquals(null, peerAonB.activeAddress)

            // Bidirectional text messages over relay
            val msgWaitB = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.MessageReceived>(mgrB2) { it.message.text == "hi over kotlin relay" }
            }
            mgrA2.sendMessage(infoB.deviceId, "hi over kotlin relay")
            withTimeout(5000L) { msgWaitB.join() }

            val msgWaitA = launch(start = CoroutineStart.UNDISPATCHED) {
                waitForEvent<ArmadaEvent.MessageReceived>(mgrA2) { it.message.text == "reply over kotlin relay" }
            }
            mgrB2.sendMessage(infoA.deviceId, "reply over kotlin relay")
            withTimeout(5000L) { msgWaitA.join() }

            // Bidirectional file transfers (A2 -> B2 and B2 -> A2) with SHA-256 verification
            val payload = ByteArray(128 * 1024) { (it % 251).toByte() }
            val expectedSha = sha256Hex(payload)
            val srcA = File(dirA, "from_a.bin").apply { writeBytes(payload) }
            val xferB = launch(start = CoroutineStart.UNDISPATCHED) {
                val ev = waitForEvent<ArmadaEvent.TransferCompleted>(mgrB2) { it.transfer.direction == com.gammagamma.armada.transfer.TransferDirection.INCOMING }
                val saved = File(ev.transfer.items[0].localPath!!)
                assertEquals(expectedSha, sha256Hex(saved.readBytes()))
            }
            mgrA2.sendFiles(infoB.deviceId, listOf(LocalFileInputSource(srcA)))
            withTimeout(10_000L) { xferB.join() }

            val srcB = File(dirB, "from_b.bin").apply { writeBytes(payload) }
            val xferA = launch(start = CoroutineStart.UNDISPATCHED) {
                val ev = waitForEvent<ArmadaEvent.TransferCompleted>(mgrA2) { it.transfer.direction == com.gammagamma.armada.transfer.TransferDirection.INCOMING }
                val saved = File(ev.transfer.items[0].localPath!!)
                assertEquals(expectedSha, sha256Hex(saved.readBytes()))
            }
            mgrB2.sendFiles(infoA.deviceId, listOf(LocalFileInputSource(srcB)))
            withTimeout(10_000L) { xferA.join() }

            // Disable relay on R -> tunnel tears down & new attempt rejected
            mgrR.setAllowPeerRelay(false)
            withTimeout(5000L) {
                while (true) {
                    val p = mgrA2.listPeers().first { it.deviceId == infoB.deviceId }
                    if (p.state != ConnectionState.CONNECTED_AUTHENTICATED) break
                    delay(50)
                }
            }
            val failed = runCatching {
                mgrA2.connectPeerViaRoute(infoB.deviceId, "relay:${infoR.deviceId}")
            }
            assertTrue("relay should reject when disabled", failed.isFailure)

            // Re-enable relay and verify direct LAN auto-upgrade when saved LAN method added
            mgrR.setAllowPeerRelay(true)
            withTimeout(8000L) {
                while (true) {
                    val p = mgrA2.listPeers().first { it.deviceId == infoB.deviceId }
                    if (p.state == ConnectionState.CONNECTED_AUTHENTICATED &&
                        p.activeTransport == com.gammagamma.armada.tailscale.ConnectionTransport.RELAY
                    ) {
                        break
                    }
                    delay(50)
                }
            }
            val infoB2 = mgrB2.localInfo()
            val curCfg = mgrA2.getPeerAccessConfig(infoB.deviceId)
            mgrA2.updatePeerAccessConfig(
                infoB.deviceId,
                curCfg.copy(
                    accessMethods = listOf(
                        com.gammagamma.armada.store.AccessMethod(
                            id = "lan-b",
                            kind = com.gammagamma.armada.store.AccessMethodKind.LAN,
                            label = "LAN",
                            address = "127.0.0.1:${infoB2.tcpPort}",
                            enabled = true,
                        ),
                    ),
                ),
            )
            mgrA2.onNetworkChanged()
            withTimeout(5000L) {
                while (true) {
                    val p = mgrA2.listPeers().first { it.deviceId == infoB.deviceId }
                    if (p.activeTransport == com.gammagamma.armada.tailscale.ConnectionTransport.LAN) break
                    delay(50)
                }
            }
        } finally {
            mgrA2.shutdown()
            mgrB2.shutdown()
            mgrR.shutdown()
        }
    }
}
