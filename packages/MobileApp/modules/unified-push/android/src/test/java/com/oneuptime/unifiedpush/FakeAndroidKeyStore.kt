package com.oneuptime.unifiedpush

import java.io.InputStream
import java.io.OutputStream
import java.security.Key
import java.security.KeyStore
import java.security.KeyStoreSpi
import java.security.Provider
import java.security.SecureRandom
import java.security.cert.Certificate
import java.security.spec.AlgorithmParameterSpec
import java.util.Collections
import java.util.Date
import java.util.Enumeration
import javax.crypto.KeyGeneratorSpi
import javax.crypto.SecretKey
import javax.crypto.spec.SecretKeySpec

/** Android's key store, which Robolectric does not have, as far as UnifiedPush's library uses it: for one AES key. */
internal class FakeAndroidKeyStore : Provider("AndroidKeyStore", 1.0, "") {
  init {
    put("KeyGenerator.AES", AesKeyGenerator::class.java.name)
    put("KeyStore.AndroidKeyStore", Keys::class.java.name)
  }

  class AesKeyGenerator : KeyGeneratorSpi() {
    override fun engineInit(random: SecureRandom?) = Unit
    override fun engineInit(params: AlgorithmParameterSpec?, random: SecureRandom?) = Unit
    override fun engineInit(keysize: Int, random: SecureRandom?) = Unit
    override fun engineGenerateKey(): SecretKey =
      SecretKeySpec(ByteArray(16).also { SecureRandom().nextBytes(it) }, "AES").also { key = it }
  }

  class Keys : KeyStoreSpi() {
    override fun engineLoad(stream: InputStream?, password: CharArray?) = Unit
    override fun engineContainsAlias(alias: String?) = key != null
    override fun engineGetEntry(alias: String?, protection: KeyStore.ProtectionParameter?) =
      key?.let { KeyStore.SecretKeyEntry(it) }

    override fun engineGetKey(alias: String?, password: CharArray?): Key? = key
    override fun engineAliases(): Enumeration<String> = Collections.emptyEnumeration()
    override fun engineSize() = 0
    override fun engineIsKeyEntry(alias: String?) = key != null
    override fun engineIsCertificateEntry(alias: String?) = false
    override fun engineGetCertificate(alias: String?): Certificate? = null
    override fun engineGetCertificateChain(alias: String?): Array<Certificate>? = null
    override fun engineGetCertificateAlias(certificate: Certificate?): String? = null
    override fun engineGetCreationDate(alias: String?): Date? = null
    override fun engineSetKeyEntry(alias: String?, key: Key?, password: CharArray?, chain: Array<Certificate>?) = Unit
    override fun engineSetKeyEntry(alias: String?, key: ByteArray?, chain: Array<Certificate>?) = Unit
    override fun engineSetCertificateEntry(alias: String?, certificate: Certificate?) = Unit
    override fun engineDeleteEntry(alias: String?) = Unit
    override fun engineStore(stream: OutputStream?, password: CharArray?) = Unit
  }

  private companion object {
    var key: SecretKey? = null
  }
}
