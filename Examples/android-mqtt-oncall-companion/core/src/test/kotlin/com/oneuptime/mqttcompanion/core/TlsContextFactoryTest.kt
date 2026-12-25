package com.oneuptime.mqttcompanion.core

import java.io.File
import java.net.InetAddress
import java.net.Socket
import java.nio.file.Files
import java.security.KeyStore
import java.security.PrivateKey
import java.security.cert.Certificate
import java.util.Base64
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory
import javax.net.ssl.TrustManagerFactory
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class TlsContextFactoryTest {

    private data class GeneratedCert(
        val certPem: String,
        val pkcs8KeyPem: String,
        val keyStore: KeyStore,
    )

    private fun generateSelfSignedCert(cn: String, keyAlg: String = "RSA"): GeneratedCert {
        val tempDir = Files.createTempDirectory("oneuptime-tls-test").toFile()
        val p12File = File(tempDir, "$cn.p12")
        val password = "changeit"
        try {
            val keySize = if (keyAlg == "EC") "256" else "2048"
            val proc = ProcessBuilder(
                "keytool",
                "-genkeypair",
                "-alias", cn,
                "-keyalg", keyAlg,
                "-keysize", keySize,
                "-sigalg", if (keyAlg == "EC") "SHA256withECDSA" else "SHA256withRSA",
                "-dname", "CN=$cn",
                "-ext", "SAN=dns:localhost,ip:127.0.0.1",
                "-validity", "2",
                "-storetype", "PKCS12",
                "-keystore", p12File.absolutePath,
                "-storepass", password,
                "-keypass", password,
            ).redirectErrorStream(true).start()
            val out = proc.inputStream.bufferedReader().readText()
            check(proc.waitFor(30, TimeUnit.SECONDS) && proc.exitValue() == 0) {
                "keytool failed: $out"
            }

            val ks = KeyStore.getInstance("PKCS12")
            p12File.inputStream().use { ks.load(it, password.toCharArray()) }
            val cert: Certificate = ks.getCertificate(cn)
            val key: PrivateKey = ks.getKey(cn, password.toCharArray()) as PrivateKey

            val encoder = Base64.getMimeEncoder(64, "\n".toByteArray())
            val certPem = "-----BEGIN CERTIFICATE-----\n" +
                encoder.encodeToString(cert.encoded) +
                "\n-----END CERTIFICATE-----\n"
            val keyPem = "-----BEGIN PRIVATE KEY-----\n" +
                encoder.encodeToString(key.encoded) +
                "\n-----END PRIVATE KEY-----\n"

            return GeneratedCert(certPem = certPem, pkcs8KeyPem = keyPem, keyStore = ks)
        } finally {
            tempDir.deleteRecursively()
        }
    }

    /** A platform that has every version of TLS it knows on, as older ones do. */
    private class OldPlatform : SSLSocketFactory() {
        private val platform = SSLContext.getDefault().socketFactory

        private fun everyVersion(): Socket = (platform.createSocket() as SSLSocket).apply {
            enabledProtocols = supportedProtocols
        }

        override fun getDefaultCipherSuites(): Array<String> = platform.defaultCipherSuites

        override fun getSupportedCipherSuites(): Array<String> = platform.supportedCipherSuites

        override fun createSocket(): Socket = everyVersion()

        override fun createSocket(socket: Socket, host: String, port: Int, autoClose: Boolean): Socket =
            everyVersion()

        override fun createSocket(host: String, port: Int): Socket = everyVersion()

        override fun createSocket(host: String, port: Int, localHost: InetAddress, localPort: Int): Socket =
            everyVersion()

        override fun createSocket(host: InetAddress, port: Int): Socket = everyVersion()

        override fun createSocket(
            host: InetAddress,
            port: Int,
            localHost: InetAddress,
            localPort: Int,
        ): Socket = everyVersion()
    }

    @Test
    fun `speaks TLS 1_3 and TLS 1_2 only, whatever the platform has on`() {
        val old = OldPlatform()
        assertTrue("TLSv1" in (old.createSocket() as SSLSocket).enabledProtocols)

        val modern = ModernTlsSocketFactory(old)
        val here = InetAddress.getLoopbackAddress()
        val sockets = listOf(
            modern.createSocket(),
            modern.createSocket(Socket(), "localhost", 443, true),
            modern.createSocket("localhost", 443),
            modern.createSocket("localhost", 443, here, 0),
            modern.createSocket(here, 443),
            modern.createSocket(here, 443, here, 0),
            TlsContextFactory.create().socketFactory.createSocket(),
        )
        for (socket in sockets) {
            assertEquals(setOf("TLSv1.2", "TLSv1.3"), (socket as SSLSocket).enabledProtocols.toSet())
        }
    }

    @Test
    fun `parses PEM cert bundles and RSA or EC PKCS8 keys and rejects incomplete mTLS pairs`() {
        val rsa = generateSelfSignedCert("rsa-test", "RSA")
        val ec = generateSelfSignedCert("ec-test", "EC")

        val certs = TlsContextFactory.parseCertificates(rsa.certPem + "\n" + ec.certPem)
        assertEquals(2, certs.size)
        assertEquals("RSA", TlsContextFactory.parsePkcs8PrivateKey(rsa.pkcs8KeyPem).algorithm)
        assertEquals("EC", TlsContextFactory.parsePkcs8PrivateKey(ec.pkcs8KeyPem).algorithm)

        assertThrows(IllegalArgumentException::class.java) {
            TlsContextFactory.create(clientCertPem = rsa.certPem, clientKeyPem = null)
        }
        assertThrows(IllegalArgumentException::class.java) {
            TlsContextFactory.parseCertificates("not a pem")
        }
    }

    @Test
    fun `supports custom internal CA and mTLS handshakes over loopback TLS`() {
        val serverCert = generateSelfSignedCert("localhost", "RSA")
        val clientCert = generateSelfSignedCert("device-01", "EC")

        val kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
        kmf.init(serverCert.keyStore, "changeit".toCharArray())

        val serverTrustStore = KeyStore.getInstance(KeyStore.getDefaultType())
        serverTrustStore.load(null, null)
        serverTrustStore.setCertificateEntry("client", clientCert.keyStore.getCertificate("device-01"))
        val tmf = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
        tmf.init(serverTrustStore)

        val serverCtx = SSLContext.getInstance("TLS")
        serverCtx.init(kmf.keyManagers, tmf.trustManagers, null)

        val serverSocket = serverCtx.serverSocketFactory.createServerSocket(0) as SSLServerSocket
        serverSocket.needClientAuth = true

        val pool = Executors.newSingleThreadExecutor()
        try {
            val serverFuture = pool.submit<String> {
                serverSocket.accept().use { accepted ->
                    val ssl = accepted as SSLSocket
                    ssl.startHandshake()
                    val peerDn = ssl.session.peerPrincipal.name
                    ssl.outputStream.write("OK\n".toByteArray())
                    ssl.outputStream.flush()
                    peerDn
                }
            }

            val clientTls = TlsContextFactory.create(
                customCaPem = serverCert.certPem,
                clientCertPem = clientCert.certPem,
                clientKeyPem = clientCert.pkcs8KeyPem,
            )
            (clientTls.socketFactory.createSocket("127.0.0.1", serverSocket.localPort) as SSLSocket).use { sock ->
                val params = sock.sslParameters
                params.endpointIdentificationAlgorithm = "HTTPS"
                sock.sslParameters = params
                sock.startHandshake()
                val reply = sock.inputStream.bufferedReader().readLine()
                assertEquals("OK", reply)
            }

            val peerDn = serverFuture.get(10, TimeUnit.SECONDS)
            assertTrue(peerDn.contains("CN=device-01"), "Unexpected peer DN: $peerDn")

            // Now verify that connecting WITHOUT the custom CA fails TLS verification.
            val rejectFuture = pool.submit {
                try {
                    serverSocket.accept().use { accepted ->
                        (accepted as SSLSocket).startHandshake()
                    }
                } catch (_: Exception) {
                    // Expected on handshake failure.
                }
            }
            val defaultTls = TlsContextFactory.create()
            assertThrows(SSLHandshakeException::class.java) {
                (defaultTls.socketFactory.createSocket("127.0.0.1", serverSocket.localPort) as SSLSocket).use { sock ->
                    sock.startHandshake()
                }
            }
            rejectFuture.get(10, TimeUnit.SECONDS)
        } finally {
            serverSocket.close()
            pool.shutdownNow()
        }
    }
}
