package com.gammagamma.armada.transport

import com.gammagamma.armada.crypto.DeviceIdentity
import com.gammagamma.armada.crypto.sha256Hex
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketAddress
import java.security.KeyStore
import java.security.SecureRandom
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager

class ArmadaTlsContext(identity: DeviceIdentity) {
    private val sslContext: SSLContext

    init {
        val keyStore = KeyStore.getInstance("PKCS12").apply {
            load(null, null)
            setKeyEntry("armada", identity.privateKey, charArrayOf(), arrayOf(identity.cert))
        }
        val kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply {
            init(keyStore, charArrayOf())
        }

        val trustManager = object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {
                validateChain(chain)
            }

            override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
                validateChain(chain)
            }

            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()

            private fun validateChain(chain: Array<out X509Certificate>?) {
                if (chain.isNullOrEmpty()) {
                    throw CertificateException("empty peer certificate chain")
                }
                chain[0].checkValidity()
            }
        }

        sslContext = SSLContext.getInstance("TLS").apply {
            init(kmf.keyManagers, arrayOf(trustManager), SecureRandom())
        }
    }

    fun createServerSocket(port: Int): SSLServerSocket {
        val factory = sslContext.serverSocketFactory
        val srv = factory.createServerSocket() as SSLServerSocket
        srv.reuseAddress = true
        srv.bind(InetSocketAddress(InetAddress.getByName("0.0.0.0"), port), 64)
        srv.needClientAuth = true
        srv.enabledProtocols = selectProtocols(srv.supportedProtocols)
        return srv
    }

    fun connect(addr: InetSocketAddress, timeoutMs: Int = 3000, sendBufferSize: Int? = null): SSLSocket {
        val sock = sslContext.socketFactory.createSocket() as SSLSocket
        try {
            sock.tcpNoDelay = true
            runCatching { sock.keepAlive = true }
            if (sendBufferSize != null) {
                runCatching { sock.sendBufferSize = sendBufferSize }
            }
            sock.enabledProtocols = selectProtocols(sock.supportedProtocols)
            sock.connect(addr, timeoutMs)
            sock.soTimeout = timeoutMs
            sock.startHandshake()
            sock.soTimeout = 0
            return sock
        } catch (t: Throwable) {
            try {
                sock.close()
            } catch (_: Throwable) {
            }
            throw t
        }
    }

    fun wrapClientSocket(tunnel: Socket, timeoutMs: Int = 5000): SSLSocket {
        val sock = sslContext.socketFactory.createSocket(
            tunnel,
            "armada.local",
            tunnel.port.coerceAtLeast(1),
            true,
        ) as SSLSocket
        try {
            sock.enabledProtocols = selectProtocols(sock.supportedProtocols)
            sock.soTimeout = timeoutMs
            sock.startHandshake()
            sock.soTimeout = 0
            return sock
        } catch (t: Throwable) {
            runCatching { sock.close() }
            throw t
        }
    }

    private fun selectProtocols(supported: Array<String>): Array<String> {
        val preferred = supported.filter { it == "TLSv1.3" || it == "TLSv1.2" }
        return if (preferred.isNotEmpty()) preferred.toTypedArray() else supported
    }

    companion object {
        fun peerFingerprint(socket: SSLSocket): String {
            val certs = socket.session.peerCertificates
            if (certs.isEmpty()) {
                throw SecurityException("peer presented no TLS certificate")
            }
            val leaf = certs[0] as? X509Certificate
                ?: throw SecurityException("peer certificate is not X.509")
            return sha256Hex(leaf.encoded)
        }
    }
}

/**
 * Plain stream-backed [Socket] wrapper around an outer [SSLSocket] so layering an inner
 * mTLS handshake never exposes the underlying raw FD (Android Conscrypt) and treats
 * shutdownInput/shutdownOutput as safe no-ops (OpenJDK SSLSocket).
 */
class RelayedTunnelSocket(
    private val outer: SSLSocket,
) : Socket() {
    override fun getInputStream(): InputStream = outer.inputStream
    override fun getOutputStream(): OutputStream = outer.outputStream
    override fun isConnected(): Boolean = outer.isConnected
    override fun isClosed(): Boolean = outer.isClosed
    override fun isInputShutdown(): Boolean = false
    override fun isOutputShutdown(): Boolean = false
    override fun shutdownInput() {}
    override fun shutdownOutput() {}
    override fun getPort(): Int = outer.port
    override fun getLocalPort(): Int = outer.localPort
    override fun getInetAddress(): InetAddress? = outer.inetAddress
    override fun getLocalAddress(): InetAddress? = outer.localAddress
    override fun getRemoteSocketAddress(): SocketAddress? = outer.remoteSocketAddress
    override fun getLocalSocketAddress(): SocketAddress? = outer.localSocketAddress
    override fun getSoTimeout(): Int = outer.soTimeout
    override fun setSoTimeout(timeout: Int) {
        outer.soTimeout = timeout
    }
    override fun getTcpNoDelay(): Boolean = outer.tcpNoDelay
    override fun setTcpNoDelay(on: Boolean) {
        outer.tcpNoDelay = on
    }
    override fun getKeepAlive(): Boolean = outer.keepAlive
    override fun setKeepAlive(on: Boolean) {
        outer.keepAlive = on
    }
    override fun setSendBufferSize(size: Int) {
        outer.sendBufferSize = size
    }
    override fun getSendBufferSize(): Int = outer.sendBufferSize
    override fun setReceiveBufferSize(size: Int) {
        outer.receiveBufferSize = size
    }
    override fun getReceiveBufferSize(): Int = outer.receiveBufferSize
    override fun close() {
        outer.close()
    }
}
