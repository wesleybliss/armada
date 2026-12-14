package com.gammagamma.armada.crypto

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import com.gammagamma.armada.protocol.ArmadaJson
import org.bouncycastle.asn1.x500.X500Name
import org.bouncycastle.asn1.x509.ExtendedKeyUsage
import org.bouncycastle.asn1.x509.Extension
import org.bouncycastle.asn1.x509.GeneralName
import org.bouncycastle.asn1.x509.GeneralNames
import org.bouncycastle.asn1.x509.KeyPurposeId
import org.bouncycastle.asn1.x509.KeyUsage
import org.bouncycastle.cert.jcajce.JcaX509CertificateConverter
import org.bouncycastle.cert.jcajce.JcaX509v3CertificateBuilder
import org.bouncycastle.openssl.PEMKeyPair
import org.bouncycastle.openssl.PEMParser
import org.bouncycastle.openssl.jcajce.JcaPEMKeyConverter
import org.bouncycastle.operator.jcajce.JcaContentSignerBuilder
import org.bouncycastle.asn1.pkcs.PrivateKeyInfo
import org.bouncycastle.util.io.pem.PemObject
import org.bouncycastle.util.io.pem.PemReader
import org.bouncycastle.util.io.pem.PemWriter
import java.io.ByteArrayInputStream
import java.io.File
import java.io.FileOutputStream
import java.io.StringReader
import java.io.StringWriter
import java.math.BigInteger
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.ECGenParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import java.util.Date
import java.util.Locale
import java.util.UUID

data class DeviceIdentity(
    val deviceId: String,
    val cert: X509Certificate,
    val certDer: ByteArray,
    val certPem: String,
    val privateKey: PrivateKey,
    val keyPem: String,
    val certFingerprint: String,
    val spkiFingerprint: String,
) {
    fun fpPrefix(): String = certFingerprint.take(16)

    companion object {
        fun generate(deviceId: String = UUID.randomUUID().toString()): DeviceIdentity {
            val kpg = KeyPairGenerator.getInstance("EC")
            kpg.initialize(ECGenParameterSpec("secp256r1"), SecureRandom())
            val keyPair = kpg.generateKeyPair()

            val now = System.currentTimeMillis()
            val notBefore = Date(now - 86_400_000L)
            val notAfter = Date(now + 3650L * 86_400_000L)
            val serial = BigInteger(128, SecureRandom()).max(BigInteger.ONE)
            val subject = X500Name("CN=$deviceId")

            val builder = JcaX509v3CertificateBuilder(
                subject,
                serial,
                notBefore,
                notAfter,
                subject,
                keyPair.public,
            )

            val san = GeneralNames(
                arrayOf(
                    GeneralName(GeneralName.dNSName, "$deviceId.armada.local"),
                    GeneralName(GeneralName.uniformResourceIdentifier, "urn:uuid:$deviceId"),
                ),
            )
            builder.addExtension(Extension.subjectAlternativeName, false, san)
            builder.addExtension(
                Extension.keyUsage,
                true,
                KeyUsage(KeyUsage.digitalSignature or KeyUsage.keyEncipherment),
            )
            builder.addExtension(
                Extension.extendedKeyUsage,
                false,
                ExtendedKeyUsage(arrayOf(KeyPurposeId.id_kp_serverAuth, KeyPurposeId.id_kp_clientAuth)),
            )

            val signer = JcaContentSignerBuilder("SHA256withECDSA").build(keyPair.private)
            val holder = builder.build(signer)
            val cert = JcaX509CertificateConverter().getCertificate(holder)

            val certPem = toPem("CERTIFICATE", cert.encoded)
            val keyPem = toPem("PRIVATE KEY", keyPair.private.encoded)
            return fromParts(deviceId, cert, certPem, keyPair.private, keyPem)
        }

        fun fromPem(deviceId: String, certPem: String, keyPem: String): DeviceIdentity {
            val cf = CertificateFactory.getInstance("X.509")
            val cert = cf.generateCertificate(ByteArrayInputStream(certPem.toByteArray(Charsets.UTF_8))) as X509Certificate
            val pemObj = PemReader(StringReader(keyPem)).use { it.readPemObject() }
                ?: error("empty key PEM")
            val privateKey: PrivateKey = if (pemObj.type == "PRIVATE KEY") {
                KeyFactory.getInstance("EC").generatePrivate(PKCS8EncodedKeySpec(pemObj.content))
            } else {
                PEMParser(StringReader(keyPem)).use { parser ->
                    val obj = parser.readObject() ?: error("empty key PEM")
                    val converter = JcaPEMKeyConverter()
                    when (obj) {
                        is PEMKeyPair -> converter.getPrivateKey(obj.privateKeyInfo)
                        is PrivateKeyInfo -> converter.getPrivateKey(obj)
                        else -> error("unsupported PEM key object: ${obj::class.java.name}")
                    }
                }
            }
            return fromParts(deviceId, cert, certPem, privateKey, keyPem)
        }

        private fun fromParts(
            deviceId: String,
            cert: X509Certificate,
            certPem: String,
            privateKey: PrivateKey,
            keyPem: String,
        ): DeviceIdentity {
            val certDer = cert.encoded
            val certFingerprint = sha256Hex(certDer)
            val spkiFingerprint = sha256Hex(cert.publicKey.encoded)
            return DeviceIdentity(
                deviceId = deviceId,
                cert = cert,
                certDer = certDer,
                certPem = certPem,
                privateKey = privateKey,
                keyPem = keyPem,
                certFingerprint = certFingerprint,
                spkiFingerprint = spkiFingerprint,
            )
        }

        private fun toPem(type: String, der: ByteArray): String {
            val sw = StringWriter()
            PemWriter(sw).use { w -> w.writeObject(PemObject(type, der)) }
            return sw.toString()
        }
    }
}

interface IdentityStore {
    suspend fun loadOrCreate(): DeviceIdentity
}

@Serializable
private data class IdentityMetadata(
    @SerialName("device_id") val deviceId: String,
)

class FileIdentityStore(private val dataDir: File) : IdentityStore {
    override suspend fun loadOrCreate(): DeviceIdentity {
        dataDir.mkdirs()
        val idFile = File(dataDir, "identity.json")
        val certFile = File(dataDir, "cert.pem")
        val keyFile = File(dataDir, "key.pem")

        if (idFile.exists() && certFile.exists() && keyFile.exists()) {
            val meta = ArmadaJson.decodeFromString<IdentityMetadata>(idFile.readText(Charsets.UTF_8))
            val certPem = certFile.readText(Charsets.UTF_8)
            val keyPem = keyFile.readText(Charsets.UTF_8)
            return DeviceIdentity.fromPem(meta.deviceId, certPem, keyPem)
        }

        val deviceId = if (idFile.exists()) {
            ArmadaJson.decodeFromString<IdentityMetadata>(idFile.readText(Charsets.UTF_8)).deviceId
        } else {
            UUID.randomUUID().toString()
        }

        val identity = DeviceIdentity.generate(deviceId)
        atomicWrite(idFile, ArmadaJson.encodeToString(IdentityMetadata(deviceId)).toByteArray(Charsets.UTF_8), false)
        atomicWrite(certFile, identity.certPem.toByteArray(Charsets.UTF_8), false)
        atomicWrite(keyFile, identity.keyPem.toByteArray(Charsets.UTF_8), true)
        return identity
    }
}

fun sha256Hex(bytes: ByteArray): String {
    val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
    return digest.joinToString("") { "%02x".format(Locale.ROOT, it) }
}

/**
 * Deterministic 8-digit SAS formatted as XXXX-XXXX matching Rust `compute_sas` byte-for-byte.
 */
fun computeSas(fpA: String, fpB: String): String {
    val a = fpA.lowercase(Locale.ROOT)
    val b = fpB.lowercase(Locale.ROOT)
    val (first, second) = if (a <= b) a to b else b to a
    val digest = MessageDigest.getInstance("SHA-256")
        .digest("$first:$second".toByteArray(Charsets.UTF_8))
    val unsigned32 =
        ((digest[0].toLong() and 0xffL) shl 24) or
            ((digest[1].toLong() and 0xffL) shl 16) or
            ((digest[2].toLong() and 0xffL) shl 8) or
            (digest[3].toLong() and 0xffL)
    val num = unsigned32 % 100_000_000L
    return "%04d-%04d".format(Locale.ROOT, num / 10_000L, num % 10_000L)
}

internal fun atomicWrite(target: File, bytes: ByteArray, ownerOnly: Boolean) {
    target.parentFile?.mkdirs()
    val tmp = File(target.parentFile ?: File("."), ".${target.name}.tmp.${UUID.randomUUID()}")
    FileOutputStream(tmp).use { fos ->
        fos.write(bytes)
        fos.flush()
        fos.fd.sync()
    }
    if (ownerOnly) {
        tmp.setReadable(false, false)
        tmp.setReadable(true, true)
        tmp.setWritable(false, false)
        tmp.setWritable(true, true)
    }
    try {
        Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
    } catch (_: Exception) {
        Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
    }
}
