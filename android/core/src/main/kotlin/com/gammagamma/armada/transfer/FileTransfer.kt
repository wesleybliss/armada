package com.gammagamma.armada.transfer

import com.gammagamma.armada.crypto.sha256Hex
import com.gammagamma.armada.protocol.DataStreamAck
import com.gammagamma.armada.protocol.DataStreamFooter
import com.gammagamma.armada.protocol.DataStreamHeader
import com.gammagamma.armada.protocol.FileOfferItem
import com.gammagamma.armada.protocol.FrameCodec
import com.gammagamma.armada.protocol.ProtocolConstants
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Locale
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import javax.net.ssl.SSLSocket

@Serializable
enum class TransferDirection {
    @SerialName("outgoing")
    OUTGOING,
    @SerialName("incoming")
    INCOMING,
}

@Serializable
enum class TransferStatus {
    @SerialName("offered")
    OFFERED,
    @SerialName("in_progress")
    IN_PROGRESS,
    @SerialName("completed")
    COMPLETED,
    @SerialName("cancelled")
    CANCELLED,
    @SerialName("failed")
    FAILED,
}

@Serializable
data class TransferItemInfo(
    @SerialName("file_id") val fileId: String,
    val name: String,
    val size: Long,
    @SerialName("local_path") val localPath: String? = null,
    @SerialName("bytes_transferred") val bytesTransferred: Long = 0L,
    val completed: Boolean = false,
)

@Serializable
data class TransferSnapshot(
    @SerialName("transfer_id") val transferId: String,
    @SerialName("peer_id") val peerId: String,
    val direction: TransferDirection,
    val status: TransferStatus,
    val items: List<TransferItemInfo>,
    @SerialName("bytes_transferred") val bytesTransferred: Long,
    @SerialName("total_bytes") val totalBytes: Long,
    val error: String? = null,
)

interface FileInputSource {
    val name: String
    val size: Long
    val mimeType: String?
    fun openStream(): InputStream
}

class LocalFileInputSource(
    private val file: File,
    override val mimeType: String? = null,
) : FileInputSource {
    override val name: String = file.name
    override val size: Long = file.length()
    override fun openStream(): InputStream = FileInputStream(file)
}

interface OutputFileSession {
    val outputStream: OutputStream
    fun commit(): String
    fun abort()
}

interface FileOutputSink {
    fun createSession(
        transferId: String,
        fileId: String,
        sanitizedName: String,
        expectedSize: Long,
    ): OutputFileSession
}

class DirectoryFileOutputSink(private val downloadDir: File) : FileOutputSink {
    override fun createSession(
        transferId: String,
        fileId: String,
        sanitizedName: String,
        expectedSize: Long,
    ): OutputFileSession {
        downloadDir.mkdirs()
        val partFile = File(
            downloadDir,
            ".$sanitizedName.${transferId.take(8)}.${UUID.randomUUID().toString().replace("-", "")}.armada.part",
        )
        val fos = FileOutputStream(partFile)
        val bos = BufferedOutputStream(fos)
        return object : OutputFileSession {
            override val outputStream: OutputStream = bos

            override fun commit(): String {
                bos.flush()
                fos.fd.sync()
                bos.close()
                val dest = uniqueDestFile(downloadDir, sanitizedName)
                if (!partFile.renameTo(dest)) {
                    partFile.copyTo(dest, overwrite = false)
                    partFile.delete()
                }
                return dest.absolutePath
            }

            override fun abort() {
                runCatching { bos.close() }
                runCatching { partFile.delete() }
            }
        }
    }
}

fun sanitizeFilename(raw: String): String {
    val lastSlash = maxOf(raw.lastIndexOf('/'), raw.lastIndexOf('\\'))
    val base = if (lastSlash >= 0) raw.substring(lastSlash + 1) else raw
    val cleaned = buildString(base.length) {
        for (c in base) {
            if (c == '/' || c == '\\' || c == '\u0000' || c.isISOControl()) append('_') else append(c)
        }
    }.trim('.', ' ')
    return if (cleaned.isEmpty() || cleaned == "." || cleaned == "..") "file" else cleaned
}

fun uniqueDestFile(dir: File, sanitized: String): File {
    val initial = File(dir, sanitized)
    if (!initial.exists()) return initial
    val dotIdx = sanitized.lastIndexOf('.')
    val (stem, ext) = if (dotIdx > 0) {
        sanitized.substring(0, dotIdx) to sanitized.substring(dotIdx + 1)
    } else {
        sanitized to null
    }
    for (i in 1..9999) {
        val candidate = if (ext != null) File(dir, "$stem ($i).$ext") else File(dir, "$stem ($i)")
        if (!candidate.exists()) return candidate
    }
    return File(dir, "${UUID.randomUUID()}-$sanitized")
}

fun randomAuthToken(): String {
    val bytes = ByteArray(16)
    SecureRandom().nextBytes(bytes)
    return bytes.joinToString("") { "%02x".format(Locale.ROOT, it) }
}

internal class OutgoingTransferEntry(
    var snapshot: TransferSnapshot,
    val sources: Map<String, FileInputSource>,
    val cancelled: AtomicBoolean = AtomicBoolean(false),
    val activeSockets: MutableList<SSLSocket> = mutableListOf(),
)

internal class IncomingTransferEntry(
    var snapshot: TransferSnapshot,
    val authToken: String,
    val peerFingerprint: String,
    val cancelled: AtomicBoolean = AtomicBoolean(false),
    val activeSessions: MutableMap<String, OutputFileSession> = mutableMapOf(),
    val activeSockets: MutableList<SSLSocket> = mutableListOf(),
    var activeStreams: Int = 0,
    var lastActivityMs: Long = System.currentTimeMillis(),
)

class TransferRegistry {
    private val mutex = Mutex()
    private val outgoing = linkedMapOf<String, OutgoingTransferEntry>()
    private val incoming = linkedMapOf<String, IncomingTransferEntry>()

    suspend fun listSnapshots(): List<TransferSnapshot> = mutex.withLock {
        (outgoing.values.map { it.snapshot } + incoming.values.map { it.snapshot })
            .sortedBy { it.transferId }
    }

    suspend fun getSnapshot(transferId: String): TransferSnapshot? = mutex.withLock {
        outgoing[transferId]?.snapshot ?: incoming[transferId]?.snapshot
    }

    suspend fun hasActiveForPeer(peerId: String): Boolean = mutex.withLock {
        val active = setOf(TransferStatus.OFFERED, TransferStatus.IN_PROGRESS)
        outgoing.values.any { it.snapshot.peerId == peerId && it.snapshot.status in active } ||
            incoming.values.any { it.snapshot.peerId == peerId && it.snapshot.status in active }
    }

    suspend fun registerOutgoing(
        transferId: String,
        peerId: String,
        files: List<Pair<FileOfferItem, FileInputSource>>,
    ): TransferSnapshot = mutex.withLock {
        val total = files.sumOf { it.first.size }
        val srcMap = linkedMapOf<String, FileInputSource>()
        val items = files.map { (item, src) ->
            srcMap[item.fileId] = src
            TransferItemInfo(
                fileId = item.fileId,
                name = item.name,
                size = item.size,
                bytesTransferred = 0L,
                completed = false,
            )
        }
        val snap = TransferSnapshot(
            transferId = transferId,
            peerId = peerId,
            direction = TransferDirection.OUTGOING,
            status = TransferStatus.OFFERED,
            items = items,
            bytesTransferred = 0L,
            totalBytes = total,
        )
        outgoing[transferId] = OutgoingTransferEntry(snap, srcMap)
        snap
    }

    suspend fun registerIncoming(
        transferId: String,
        peerId: String,
        peerFingerprint: String,
        offerItems: List<FileOfferItem>,
    ): Pair<TransferSnapshot, String> = mutex.withLock {
        val token = randomAuthToken()
        val total = offerItems.sumOf { it.size }
        val items = offerItems.map { item ->
            TransferItemInfo(
                fileId = item.fileId,
                name = item.name,
                size = item.size,
                bytesTransferred = 0L,
                completed = false,
            )
        }
        val snap = TransferSnapshot(
            transferId = transferId,
            peerId = peerId,
            direction = TransferDirection.INCOMING,
            status = TransferStatus.IN_PROGRESS,
            items = items,
            bytesTransferred = 0L,
            totalBytes = total,
        )
        incoming[transferId] = IncomingTransferEntry(snap, token, peerFingerprint)
        snap to token
    }

    internal suspend fun takeOutgoingForExecution(
        transferId: String,
    ): Triple<AtomicBoolean, List<Pair<TransferItemInfo, FileInputSource>>, OutgoingTransferEntry>? = mutex.withLock {
        val entry = outgoing[transferId] ?: return@withLock null
        if (entry.snapshot.status in setOf(TransferStatus.COMPLETED, TransferStatus.CANCELLED, TransferStatus.FAILED)) {
            return@withLock null
        }
        entry.snapshot = entry.snapshot.copy(status = TransferStatus.IN_PROGRESS)
        val pairs = entry.snapshot.items.mapNotNull { item ->
            entry.sources[item.fileId]?.let { item to it }
        }
        Triple(entry.cancelled, pairs, entry)
    }

    internal suspend fun attachOutgoingSocket(transferId: String, sock: SSLSocket) {
        mutex.withLock {
            outgoing[transferId]?.activeSockets?.add(sock)
        }
    }

    internal suspend fun detachOutgoingSocket(transferId: String, sock: SSLSocket) {
        mutex.withLock {
            outgoing[transferId]?.activeSockets?.remove(sock)
        }
    }

    suspend fun updateOutgoingProgress(
        transferId: String,
        fileId: String,
        bytes: Long,
        completed: Boolean,
    ): TransferSnapshot? = mutex.withLock {
        val entry = outgoing[transferId] ?: return@withLock null
        if (entry.snapshot.status in setOf(TransferStatus.COMPLETED, TransferStatus.CANCELLED, TransferStatus.FAILED)) {
            return@withLock null
        }
        val updatedItems = entry.snapshot.items.map { item ->
            if (item.fileId == fileId) {
                item.copy(
                    bytesTransferred = maxOf(item.bytesTransferred, bytes),
                    completed = item.completed || completed,
                )
            } else {
                item
            }
        }
        entry.snapshot = entry.snapshot.copy(
            items = updatedItems,
            bytesTransferred = updatedItems.sumOf { it.bytesTransferred },
        )
        entry.snapshot
    }

    suspend fun finishOutgoing(
        transferId: String,
        status: TransferStatus,
        error: String? = null,
    ): TransferSnapshot? = mutex.withLock {
        val entry = outgoing[transferId] ?: return@withLock null
        entry.snapshot = entry.snapshot.copy(status = status, error = error)
        entry.snapshot
    }

    internal suspend fun validateIncomingStream(
        transferId: String,
        fileId: String,
        authToken: String,
        tlsPeerFp: String,
        socket: SSLSocket,
    ): Triple<AtomicBoolean, String, Long> = mutex.withLock {
        val entry = incoming[transferId] ?: throw IOException("unknown transfer_id")
        if (!entry.peerFingerprint.equals(tlsPeerFp, ignoreCase = true)) {
            throw SecurityException("data stream TLS fingerprint mismatch")
        }
        if (entry.authToken != authToken) {
            throw IOException("invalid transfer auth_token")
        }
        if (entry.cancelled.get() || entry.snapshot.status in setOf(TransferStatus.CANCELLED, TransferStatus.FAILED, TransferStatus.COMPLETED)) {
            throw CancellationException("transfer cancelled")
        }
        val item = entry.snapshot.items.firstOrNull { it.fileId == fileId }
            ?: throw IOException("unknown file_id")
        if (item.completed) {
            throw IOException("file already completed")
        }
        entry.activeSockets.add(socket)
        entry.activeStreams += 1
        entry.lastActivityMs = System.currentTimeMillis()
        Triple(entry.cancelled, item.name, item.size)
    }

    internal suspend fun registerIncomingSession(transferId: String, fileId: String, session: OutputFileSession) {
        mutex.withLock {
            incoming[transferId]?.activeSessions?.put(fileId, session)
        }
    }

    internal suspend fun detachIncomingStream(transferId: String, fileId: String, socket: SSLSocket) {
        mutex.withLock {
            incoming[transferId]?.let { entry ->
                entry.activeSockets.remove(socket)
                entry.activeSessions.remove(fileId)
                entry.activeStreams = (entry.activeStreams - 1).coerceAtLeast(0)
                entry.lastActivityMs = System.currentTimeMillis()
            }
        }
    }

    suspend fun incomingIdleCheck(transferId: String, nowMs: Long, timeoutMs: Long): Boolean? = mutex.withLock {
        val entry = incoming[transferId] ?: return@withLock null
        if (entry.snapshot.status != TransferStatus.IN_PROGRESS) return@withLock null
        entry.activeStreams == 0 && (nowMs - entry.lastActivityMs) >= timeoutMs
    }

    suspend fun updateIncomingProgress(
        transferId: String,
        fileId: String,
        bytes: Long,
        completed: Boolean,
        savedPath: String? = null,
    ): TransferSnapshot? = mutex.withLock {
        val entry = incoming[transferId] ?: return@withLock null
        if (entry.snapshot.status in setOf(TransferStatus.COMPLETED, TransferStatus.CANCELLED, TransferStatus.FAILED)) {
            return@withLock null
        }
        entry.lastActivityMs = System.currentTimeMillis()
        if (completed) {
            entry.activeSessions.remove(fileId)
        }
        val updatedItems = entry.snapshot.items.map { item ->
            if (item.fileId == fileId) {
                item.copy(
                    bytesTransferred = maxOf(item.bytesTransferred, bytes),
                    completed = item.completed || completed,
                    localPath = savedPath ?: item.localPath,
                )
            } else {
                item
            }
        }
        val allDone = updatedItems.all { it.completed }
        entry.snapshot = entry.snapshot.copy(
            items = updatedItems,
            bytesTransferred = updatedItems.sumOf { it.bytesTransferred },
            status = if (allDone) TransferStatus.COMPLETED else entry.snapshot.status,
        )
        entry.snapshot
    }

    suspend fun failIncoming(transferId: String, error: String): TransferSnapshot? = mutex.withLock {
        val entry = incoming[transferId] ?: return@withLock null
        if (entry.snapshot.status in setOf(TransferStatus.COMPLETED, TransferStatus.CANCELLED, TransferStatus.FAILED)) {
            return@withLock null
        }
        entry.cancelled.set(true)
        entry.activeSessions.values.forEach { it.abort() }
        entry.activeSessions.clear()
        entry.activeSockets.forEach { runCatching { it.close() } }
        entry.activeSockets.clear()
        entry.snapshot = entry.snapshot.copy(status = TransferStatus.FAILED, error = error)
        entry.snapshot
    }

    suspend fun cancelTransfer(transferId: String, reason: String): Pair<String, TransferSnapshot>? = mutex.withLock {
        outgoing[transferId]?.let { entry ->
            if (entry.snapshot.status !in setOf(TransferStatus.COMPLETED, TransferStatus.CANCELLED, TransferStatus.FAILED)) {
                entry.cancelled.set(true)
                entry.activeSockets.forEach { runCatching { it.close() } }
                entry.activeSockets.clear()
                entry.snapshot = entry.snapshot.copy(status = TransferStatus.CANCELLED, error = reason)
                return@withLock entry.snapshot.peerId to entry.snapshot
            }
        }
        incoming[transferId]?.let { entry ->
            if (entry.snapshot.status !in setOf(TransferStatus.COMPLETED, TransferStatus.CANCELLED, TransferStatus.FAILED)) {
                entry.cancelled.set(true)
                entry.activeSessions.values.forEach { it.abort() }
                entry.activeSessions.clear()
                entry.activeSockets.forEach { runCatching { it.close() } }
                entry.activeSockets.clear()
                entry.snapshot = entry.snapshot.copy(status = TransferStatus.CANCELLED, error = reason)
                return@withLock entry.snapshot.peerId to entry.snapshot
            }
        }
        null
    }
}

object DataStreamIo {
    suspend fun streamSendFile(
        socket: SSLSocket,
        transferId: String,
        fileId: String,
        authToken: String,
        source: FileInputSource,
        cancelled: AtomicBoolean,
        idleTimeoutMs: Long = 20_000L,
        onProgress: suspend (Long, Long) -> Unit,
    ): DataStreamAck = coroutineScope {
        val lastActivityMs = AtomicLong(System.currentTimeMillis())
        val waitingForAck = AtomicBoolean(false)
        val timedOut = AtomicBoolean(false)
        val pollMs = minOf(1000L, maxOf(50L, idleTimeoutMs / 4L))
        val watchdog = launch(Dispatchers.IO) {
            while (isActive) {
                delay(pollMs)
                val limit = if (waitingForAck.get()) idleTimeoutMs * 2L else idleTimeoutMs
                if (System.currentTimeMillis() - lastActivityMs.get() >= limit) {
                    timedOut.set(true)
                    runCatching { socket.close() }
                    break
                }
            }
        }

        try {
            val out = DataOutputStream(
                BufferedOutputStream(socket.outputStream, ProtocolConstants.DATA_CHUNK_SIZE + 64),
            )
            val inp = DataInputStream(BufferedInputStream(socket.inputStream))

            out.writeByte(ProtocolConstants.STREAM_DATA.toInt())
            FrameCodec.writeJsonFrame(
                out,
                DataStreamHeader(
                    version = 1,
                    transferId = transferId,
                    fileId = fileId,
                    authToken = authToken,
                ),
            )
            lastActivityMs.set(System.currentTimeMillis())

            val md = MessageDigest.getInstance("SHA-256")
            val buf = ByteArray(ProtocolConstants.DATA_CHUNK_SIZE)
            var sentBytes = 0L
            var lastReportMs = System.currentTimeMillis()
            var bytesSinceReport = 0L

            source.openStream().use { src ->
                while (true) {
                    if (cancelled.get()) {
                        throw CancellationException("transfer cancelled")
                    }
                    val n = src.read(buf)
                    if (n < 0) break
                    if (n == 0) continue
                    md.update(buf, 0, n)
                    out.writeInt(n)
                    out.write(buf, 0, n)
                    out.flush()
                    lastActivityMs.set(System.currentTimeMillis())
                    sentBytes += n
                    bytesSinceReport += n

                    val now = System.currentTimeMillis()
                    if (bytesSinceReport >= 262_144L || now - lastReportMs >= 100L) {
                        onProgress(sentBytes, source.size)
                        lastReportMs = now
                        bytesSinceReport = 0L
                    }
                }
            }

            // End-of-stream zero-length chunk
            out.writeInt(0)
            val sha = md.digest().joinToString("") { "%02x".format(Locale.ROOT, it) }
            FrameCodec.writeJsonFrame(out, DataStreamFooter(sha256 = sha, totalBytes = sentBytes))
            lastActivityMs.set(System.currentTimeMillis())
            onProgress(sentBytes, source.size)

            waitingForAck.set(true)
            lastActivityMs.set(System.currentTimeMillis())
            runCatching {
                socket.soTimeout = (idleTimeoutMs * 2L).coerceIn(200L, Int.MAX_VALUE.toLong()).toInt()
            }
            val ack: DataStreamAck = FrameCodec.readJsonFrame(inp)
            if (!ack.ok) {
                throw IOException(ack.error ?: "receiver rejected file")
            }
            ack
        } catch (t: Throwable) {
            if (cancelled.get()) {
                throw CancellationException("transfer cancelled")
            }
            if (timedOut.get()) {
                throw IOException("data stream timed out after ${idleTimeoutMs}ms", t)
            }
            throw t
        } finally {
            watchdog.cancel()
        }
    }

    suspend fun streamReceiveFile(
        socket: SSLSocket,
        inp: DataInputStream,
        out: DataOutputStream,
        outputSink: FileOutputSink,
        registry: TransferRegistry,
        tlsPeerFp: String,
        idleTimeoutMs: Long = 20_000L,
        onProgress: suspend (String, String, Long, Long) -> Unit,
        onFailed: suspend (TransferSnapshot) -> Unit = {},
    ): Quad<String, String, Long, String> = coroutineScope {
        val lastActivityMs = AtomicLong(System.currentTimeMillis())
        val timedOut = AtomicBoolean(false)
        val pollMs = minOf(1000L, maxOf(50L, idleTimeoutMs / 4L))
        runCatching {
            socket.soTimeout = idleTimeoutMs.coerceIn(200L, Int.MAX_VALUE.toLong()).toInt()
        }
        val watchdog = launch(Dispatchers.IO) {
            while (isActive) {
                delay(pollMs)
                if (System.currentTimeMillis() - lastActivityMs.get() >= idleTimeoutMs) {
                    timedOut.set(true)
                    runCatching { socket.close() }
                    break
                }
            }
        }

        try {
            val header: DataStreamHeader = FrameCodec.readJsonFrame(inp)
            lastActivityMs.set(System.currentTimeMillis())
            val (cancelled, rawName, expectedSize) = try {
                registry.validateIncomingStream(
                    transferId = header.transferId,
                    fileId = header.fileId,
                    authToken = header.authToken,
                    tlsPeerFp = tlsPeerFp,
                    socket = socket,
                )
            } catch (t: Throwable) {
                runCatching {
                    socket.soTimeout = 2000
                    FrameCodec.writeJsonFrame(
                        out,
                        DataStreamAck(ok = false, savedPath = null, error = t.message),
                    )
                }
                throw t
            }

            var session: OutputFileSession? = null
            try {
                val sanitized = sanitizeFilename(rawName)
                val createdSession = outputSink.createSession(header.transferId, header.fileId, sanitized, expectedSize)
                session = createdSession
                registry.registerIncomingSession(header.transferId, header.fileId, createdSession)

                val md = MessageDigest.getInstance("SHA-256")
                var totalReceived = 0L
                var lastReportMs = System.currentTimeMillis()
                var bytesSinceReport = 0L
                val buf = ByteArray(ProtocolConstants.DATA_CHUNK_SIZE)

                while (true) {
                    if (cancelled.get()) {
                        throw CancellationException("transfer cancelled")
                    }
                    val chunkLen = inp.readInt()
                    if (chunkLen == 0) {
                        lastActivityMs.set(System.currentTimeMillis())
                        break
                    }
                    if (chunkLen < 0 || chunkLen > 4 * 1024 * 1024) {
                        throw IOException("invalid data chunk length: $chunkLen")
                    }
                    val chunk = if (chunkLen <= buf.size) buf else ByteArray(chunkLen)
                    inp.readFully(chunk, 0, chunkLen)
                    lastActivityMs.set(System.currentTimeMillis())
                    createdSession.outputStream.write(chunk, 0, chunkLen)
                    md.update(chunk, 0, chunkLen)
                    totalReceived += chunkLen
                    bytesSinceReport += chunkLen

                    val now = System.currentTimeMillis()
                    if (bytesSinceReport >= 262_144L || now - lastReportMs >= 100L) {
                        onProgress(header.transferId, header.fileId, totalReceived, expectedSize)
                        lastReportMs = now
                        bytesSinceReport = 0L
                    }
                }

                val footer: DataStreamFooter = FrameCodec.readJsonFrame(inp)
                lastActivityMs.set(System.currentTimeMillis())
                val actualSha = md.digest().joinToString("") { "%02x".format(Locale.ROOT, it) }
                if (totalReceived != footer.totalBytes || totalReceived != expectedSize) {
                    throw IOException(
                        "byte count mismatch: got $totalReceived, footer ${footer.totalBytes}, expected $expectedSize",
                    )
                }
                if (!actualSha.equals(footer.sha256, ignoreCase = true)) {
                    throw IOException("SHA-256 mismatch: expected ${footer.sha256}, got $actualSha")
                }

                val savedPath = createdSession.commit()
                lastActivityMs.set(System.currentTimeMillis())
                onProgress(header.transferId, header.fileId, totalReceived, expectedSize)
                runCatching { socket.soTimeout = 5000 }
                FrameCodec.writeJsonFrame(out, DataStreamAck(ok = true, savedPath = savedPath, error = null))
                Quad(header.transferId, header.fileId, totalReceived, savedPath)
            } catch (t: Throwable) {
                session?.abort()
                if (t is CancellationException || cancelled.get()) {
                    runCatching {
                        socket.soTimeout = 2000
                        FrameCodec.writeJsonFrame(
                            out,
                            DataStreamAck(ok = false, savedPath = null, error = "cancelled"),
                        )
                    }
                    throw if (t is CancellationException) t else CancellationException("transfer cancelled")
                } else {
                    val errMsg = if (timedOut.get()) {
                        "data stream read timed out after ${idleTimeoutMs}ms"
                    } else {
                        t.message ?: t::class.java.simpleName
                    }
                    runCatching {
                        socket.soTimeout = 2000
                        FrameCodec.writeJsonFrame(
                            out,
                            DataStreamAck(ok = false, savedPath = null, error = errMsg),
                        )
                    }
                    registry.failIncoming(header.transferId, errMsg)?.let { onFailed(it) }
                    throw if (timedOut.get()) IOException(errMsg, t) else t
                }
            } finally {
                registry.detachIncomingStream(header.transferId, header.fileId, socket)
            }
        } catch (t: Throwable) {
            if (timedOut.get() && t !is IOException) {
                throw IOException("data stream read timed out after ${idleTimeoutMs}ms", t)
            }
            throw t
        } finally {
            watchdog.cancel()
        }
    }
}

data class Quad<A, B, C, D>(val first: A, val second: B, val third: C, val fourth: D)
