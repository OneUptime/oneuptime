package com.oneuptime.mqttcompanion.core

import java.io.ByteArrayInputStream
import java.net.InetAddress
import java.net.Socket
import java.security.KeyFactory
import java.security.KeyStore
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.cert.Certificate
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.PKCS8EncodedKeySpec
import java.util.Base64
import javax.net.ssl.KeyManager
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory
import javax.net.ssl.TrustManager
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager

data class TlsMaterial(
    val sslContext: SSLContext,
    val socketFactory: SSLSocketFactory,
    val trustManager: X509TrustManager,
)

/**
 * Makes sockets that speak TLS 1.3 and TLS 1.2 only. A "TLS" context leaves what is older to the
 * platform, and Android 8 and 9 still have TLS 1.0 and 1.1 on.
 */
internal class ModernTlsSocketFactory(private val platform: SSLSocketFactory) : SSLSocketFactory() {
    override fun getDefaultCipherSuites(): Array<String> = platform.defaultCipherSuites

    override fun getSupportedCipherSuites(): Array<String> = platform.supportedCipherSuites

    override fun createSocket(): Socket = modernOnly(platform.createSocket())

    override fun createSocket(socket: Socket, host: String, port: Int, autoClose: Boolean): Socket =
        modernOnly(platform.createSocket(socket, host, port, autoClose))

    override fun createSocket(host: String, port: Int): Socket =
        modernOnly(platform.createSocket(host, port))

    override fun createSocket(host: String, port: Int, localHost: InetAddress, localPort: Int): Socket =
        modernOnly(platform.createSocket(host, port, localHost, localPort))

    override fun createSocket(host: InetAddress, port: Int): Socket =
        modernOnly(platform.createSocket(host, port))

    override fun createSocket(
        host: InetAddress,
        port: Int,
        localHost: InetAddress,
        localPort: Int,
    ): Socket = modernOnly(platform.createSocket(host, port, localHost, localPort))

    private fun modernOnly(socket: Socket): Socket {
        if (socket is SSLSocket) {
            socket.enabledProtocols =
                socket.supportedProtocols.filter { it in MODERN_PROTOCOLS }.toTypedArray()
        }
        return socket
    }

    private companion object {
        val MODERN_PROTOCOLS: Set<String> = setOf("TLSv1.3", "TLSv1.2")
    }
}

/**
 * Builds standard JDK/Android TLS contexts supporting custom internal PEM CA
 * bundles and optional mTLS client certificate + PKCS#8 private key pairs.
 */
object TlsContextFactory {
    private val CERT_BLOCK_REGEX: Regex = Regex(
        "-----BEGIN CERTIFICATE-----([\\s\\S]*?)-----END CERTIFICATE-----",
    )
    private val PKCS8_KEY_REGEX: Regex = Regex(
        "-----BEGIN PRIVATE KEY-----([\\s\\S]*?)-----END PRIVATE KEY-----",
    )
    private val SUPPORTED_KEY_ALGORITHMS: List<String> = listOf("RSA", "EC", "Ed25519", "EdDSA")

    fun create(
        customCaPem: String? = null,
        clientCertPem: String? = null,
        clientKeyPem: String? = null,
        trustSystemCasWhenCustomProvided: Boolean = false,
    ): TlsMaterial {
        val trustManager = buildTrustManager(customCaPem, trustSystemCasWhenCustomProvided)
        val keyManagers = buildKeyManagers(clientCertPem, clientKeyPem)

        val sslContext = SSLContext.getInstance("TLS")
        sslContext.init(keyManagers, arrayOf<TrustManager>(trustManager), SecureRandom())
        return TlsMaterial(
            sslContext = sslContext,
            socketFactory = ModernTlsSocketFactory(sslContext.socketFactory),
            trustManager = trustManager,
        )
    }

    fun parseCertificates(pem: String): List<X509Certificate> {
        val matches = CERT_BLOCK_REGEX.findAll(pem).toList()
        if (matches.isEmpty()) {
            throw IllegalArgumentException("No PEM CERTIFICATE blocks found.")
        }
        val factory = CertificateFactory.getInstance("X.509")
        return matches.map { match ->
            val base64 = match.groupValues[1].replace(Regex("\\s+"), "")
            val der = Base64.getDecoder().decode(base64)
            factory.generateCertificate(ByteArrayInputStream(der)) as X509Certificate
        }
    }

    fun parsePkcs8PrivateKey(pem: String): PrivateKey {
        val match = PKCS8_KEY_REGEX.find(pem)
            ?: throw IllegalArgumentException(
                "Private key must be in unencrypted PKCS#8 PEM format (-----BEGIN PRIVATE KEY-----).",
            )
        val base64 = match.groupValues[1].replace(Regex("\\s+"), "")
        val der = Base64.getDecoder().decode(base64)
        val spec = PKCS8EncodedKeySpec(der)

        var lastError: Exception? = null
        for (algorithm in SUPPORTED_KEY_ALGORITHMS) {
            try {
                return KeyFactory.getInstance(algorithm).generatePrivate(spec)
            } catch (ex: Exception) {
                lastError = ex
            }
        }
        throw IllegalArgumentException(
            "Unsupported PKCS#8 private key algorithm (tried ${SUPPORTED_KEY_ALGORITHMS.joinToString()}): ${lastError?.message}",
        )
    }

    private fun buildTrustManager(
        customCaPem: String?,
        trustSystemCasWhenCustomProvided: Boolean,
    ): X509TrustManager {
        val trimmedCa = customCaPem?.trim().orEmpty()
        if (trimmedCa.isEmpty()) {
            return defaultSystemTrustManager()
        }

        val customCerts = parseCertificates(trimmedCa)
        val keyStore = KeyStore.getInstance(KeyStore.getDefaultType())
        keyStore.load(null, null)

        var index = 0
        if (trustSystemCasWhenCustomProvided) {
            for (sysCert in defaultSystemTrustManager().acceptedIssuers) {
                keyStore.setCertificateEntry("sys-ca-${index++}", sysCert)
            }
        }
        for (cert in customCerts) {
            keyStore.setCertificateEntry("custom-ca-${index++}", cert)
        }

        val tmf = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
        tmf.init(keyStore)
        return tmf.trustManagers.filterIsInstance<X509TrustManager>().firstOrNull()
            ?: throw IllegalStateException("No X509TrustManager available.")
    }

    private fun buildKeyManagers(
        clientCertPem: String?,
        clientKeyPem: String?,
    ): Array<KeyManager>? {
        val trimmedCert = clientCertPem?.trim().orEmpty()
        val trimmedKey = clientKeyPem?.trim().orEmpty()
        if (trimmedCert.isEmpty() && trimmedKey.isEmpty()) {
            return null
        }
        if (trimmedCert.isEmpty() || trimmedKey.isEmpty()) {
            throw IllegalArgumentException(
                "Both client certificate PEM and client private key PEM must be provided for mTLS.",
            )
        }

        val certChain: Array<Certificate> = parseCertificates(trimmedCert).toTypedArray()
        val privateKey = parsePkcs8PrivateKey(trimmedKey)

        val keyStore = KeyStore.getInstance(KeyStore.getDefaultType())
        keyStore.load(null, null)
        val password = CharArray(0)
        keyStore.setKeyEntry("mtls-client", privateKey, password, certChain)

        val kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
        kmf.init(keyStore, password)
        return kmf.keyManagers
    }

    private fun defaultSystemTrustManager(): X509TrustManager {
        val tmf = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
        tmf.init(null as KeyStore?)
        return tmf.trustManagers.filterIsInstance<X509TrustManager>().firstOrNull()
            ?: throw IllegalStateException("No default system X509TrustManager available.")
    }
}
