import crypto from "crypto";

/*
 * PURE-NODE RFC 3711 SRTP CRYPTO ENGINE (AES_CM_128_HMAC_SHA1_80 & _32).
 *
 * Uses Node.js built-in crypto only (zero native C++ addons) for slim
 * multi-arch air-gapped containers:
 *   - RFC 3711 Section 4.3.1 AES-CM Key Derivation Function (KDF)
 *   - RFC 3711 Section 4.1.1 AES-128-CTR payload encryption/decryption
 *   - RFC 3711 Section 4.2.1 HMAC-SHA1-80 and HMAC-SHA1-32 packet auth
 *   - RFC 3711 Section 3.3.1 / Appendix A ROC rollover & 64-packet replay window
 */

export type SrtpCryptoSuite =
  | "AES_CM_128_HMAC_SHA1_80"
  | "AES_CM_128_HMAC_SHA1_32";

export type SipSrtpMode = "off" | "optional" | "required";

export interface SrtpSessionKeys {
  sessionEncKey: Buffer; // 16 bytes (128 bits)
  sessionAuthKey: Buffer; // 20 bytes (160 bits)
  sessionSalt: Buffer; // 14 bytes (112 bits)
}

export const SRTP_MASTER_KEY_LENGTH: number = 16;
export const SRTP_MASTER_SALT_LENGTH: number = 14;
export const SRTP_KEY_MATERIAL_LENGTH: number =
  SRTP_MASTER_KEY_LENGTH + SRTP_MASTER_SALT_LENGTH; // 30 bytes

const LABEL_SRTP_ENCRYPTION: number = 0x00;
const LABEL_SRTP_AUTH: number = 0x01;
const LABEL_SRTP_SALT: number = 0x02;

const REPLAY_WINDOW_SIZE: bigint = 64n;
const REPLAY_WINDOW_MASK: bigint = (1n << REPLAY_WINDOW_SIZE) - 1n;

const SDP_CRYPTO_INLINE_PATTERN: RegExp = /inline:[A-Za-z0-9+/=_-]+/gi;

export function scrubSdpCryptoKeys(text: string): string {
  return (text || "").replace(
    SDP_CRYPTO_INLINE_PATTERN,
    "inline:***REDACTED***",
  );
}

export function isSupportedSrtpSuite(value: string): value is SrtpCryptoSuite {
  return (
    value === "AES_CM_128_HMAC_SHA1_80" || value === "AES_CM_128_HMAC_SHA1_32"
  );
}

export function getAuthTagLength(suite: SrtpCryptoSuite): number {
  return suite === "AES_CM_128_HMAC_SHA1_32" ? 4 : 10;
}

/**
 * RFC 3711 Section 4.3.1 AES-CM Key Derivation Function.
 * Assumes standard SDES key_derivation_rate == 0 (r = 0).
 */
export function deriveSrtpKey(params: {
  masterKey: Buffer;
  masterSalt: Buffer;
  label: number;
  outputLength: number;
  r?: bigint | undefined;
}): Buffer {
  if (params.masterKey.length !== SRTP_MASTER_KEY_LENGTH) {
    throw new Error(`SRTP master key must be ${SRTP_MASTER_KEY_LENGTH} bytes.`);
  }
  if (params.masterSalt.length !== SRTP_MASTER_SALT_LENGTH) {
    throw new Error(
      `SRTP master salt must be ${SRTP_MASTER_SALT_LENGTH} bytes.`,
    );
  }

  // key_id = (label << 48) | r  (7 bytes)
  const r: bigint = params.r ?? 0n;
  const keyId: Buffer = Buffer.alloc(7);
  keyId[0] = params.label & 0xff;
  keyId[1] = Number((r >> 40n) & 0xffn);
  keyId[2] = Number((r >> 32n) & 0xffn);
  keyId[3] = Number((r >> 24n) & 0xffn);
  keyId[4] = Number((r >> 16n) & 0xffn);
  keyId[5] = Number((r >> 8n) & 0xffn);
  keyId[6] = Number(r & 0xffn);

  // x = masterSalt XOR (7 zero bytes || key_id) -> 14 bytes; IV = x || 0x0000
  const iv: Buffer = Buffer.alloc(16, 0);
  params.masterSalt.copy(iv, 0, 0, SRTP_MASTER_SALT_LENGTH);
  for (let i: number = 0; i < 7; i++) {
    iv[7 + i] = iv[7 + i]! ^ keyId[i]!;
  }

  const cipher: crypto.Cipheriv = crypto.createCipheriv(
    "aes-128-ctr",
    params.masterKey,
    iv,
  );
  const zeros: Buffer = Buffer.alloc(params.outputLength, 0);
  return Buffer.concat([cipher.update(zeros), cipher.final()]);
}

export function deriveSrtpSessionKeys(
  masterKey: Buffer,
  masterSalt: Buffer,
): SrtpSessionKeys {
  return {
    sessionEncKey: deriveSrtpKey({
      masterKey,
      masterSalt,
      label: LABEL_SRTP_ENCRYPTION,
      outputLength: 16,
    }),
    sessionAuthKey: deriveSrtpKey({
      masterKey,
      masterSalt,
      label: LABEL_SRTP_AUTH,
      outputLength: 20,
    }),
    sessionSalt: deriveSrtpKey({
      masterKey,
      masterSalt,
      label: LABEL_SRTP_SALT,
      outputLength: 14,
    }),
  };
}

/**
 * RFC 3711 Section 4.1.1 AES-CM IV construction:
 * IV = (k_s * 2^16) XOR (SSRC * 2^64) XOR (i * 2^16)
 * where i = (ROC << 16) | SEQ.
 */
export function buildAesCmIv(
  sessionSalt: Buffer,
  ssrc: number,
  roc: number,
  seq: number,
): Buffer {
  const iv: Buffer = Buffer.alloc(16, 0);
  sessionSalt.copy(iv, 0, 0, SRTP_MASTER_SALT_LENGTH);

  // XOR 32-bit big-endian SSRC at bytes 4..7
  iv[4] = iv[4]! ^ ((ssrc >>> 24) & 0xff);
  iv[5] = iv[5]! ^ ((ssrc >>> 16) & 0xff);
  iv[6] = iv[6]! ^ ((ssrc >>> 8) & 0xff);
  iv[7] = iv[7]! ^ (ssrc & 0xff);

  // XOR 32-bit big-endian ROC at bytes 8..11
  iv[8] = iv[8]! ^ ((roc >>> 24) & 0xff);
  iv[9] = iv[9]! ^ ((roc >>> 16) & 0xff);
  iv[10] = iv[10]! ^ ((roc >>> 8) & 0xff);
  iv[11] = iv[11]! ^ (roc & 0xff);

  // XOR 16-bit big-endian SEQ at bytes 12..13
  iv[12] = iv[12]! ^ ((seq >>> 8) & 0xff);
  iv[13] = iv[13]! ^ (seq & 0xff);

  // Bytes 14..15 remain 0x0000 (initial 16-bit block counter).
  return iv;
}

export function aesCmCrypt(
  sessionEncKey: Buffer,
  sessionSalt: Buffer,
  ssrc: number,
  roc: number,
  seq: number,
  payload: Buffer,
): Buffer {
  if (payload.length === 0) {
    return Buffer.alloc(0);
  }
  const iv: Buffer = buildAesCmIv(sessionSalt, ssrc, roc, seq);
  const cipher: crypto.Cipheriv = crypto.createCipheriv(
    "aes-128-ctr",
    sessionEncKey,
    iv,
  );
  return Buffer.concat([cipher.update(payload), cipher.final()]);
}

function getRtpHeaderLength(packet: Buffer): number | null {
  if (packet.length < 12) {
    return null;
  }
  const version: number = (packet[0]! >> 6) & 0x03;
  if (version !== 2) {
    return null;
  }
  const csrcCount: number = packet[0]! & 0x0f;
  const hasExtension: boolean = (packet[0]! & 0x10) !== 0;
  let offset: number = 12 + csrcCount * 4;
  if (offset > packet.length) {
    return null;
  }
  if (hasExtension) {
    if (offset + 4 > packet.length) {
      return null;
    }
    const extWords: number = packet.readUInt16BE(offset + 2);
    offset += 4 + extWords * 4;
    if (offset > packet.length) {
      return null;
    }
  }
  return offset;
}

export default class SrtpContext {
  public readonly suite: SrtpCryptoSuite;
  private readonly authTagLen: number;
  private readonly sessionKeys: SrtpSessionKeys;

  private initialized: boolean = false;
  private roc: number = 0;
  private s_l: number = 0;
  private replayWindow: bigint = 0n;

  public constructor(params: {
    suite: SrtpCryptoSuite;
    masterKey: Buffer;
    masterSalt: Buffer;
    initialRoc?: number | undefined;
  }) {
    this.suite = params.suite;
    this.authTagLen = getAuthTagLength(params.suite);
    this.sessionKeys = deriveSrtpSessionKeys(
      params.masterKey,
      params.masterSalt,
    );
    if (params.initialRoc !== undefined && params.initialRoc > 0) {
      this.roc = params.initialRoc >>> 0;
    }
  }

  public getSessionKeys(): SrtpSessionKeys {
    return this.sessionKeys;
  }

  public getRoc(): number {
    return this.roc;
  }

  private computeAuthTag(authenticatedPortion: Buffer, roc: number): Buffer {
    const rocBuf: Buffer = Buffer.alloc(4);
    rocBuf.writeUInt32BE(roc >>> 0, 0);
    const hmac: crypto.Hmac = crypto.createHmac(
      "sha1",
      this.sessionKeys.sessionAuthKey,
    );
    hmac.update(authenticatedPortion);
    hmac.update(rocBuf);
    return hmac.digest().subarray(0, this.authTagLen);
  }

  /**
   * Encrypts an outgoing RTP packet in-place format and appends the SRTP auth tag.
   */
  public protect(rtpPacket: Buffer): Buffer {
    const headerLen: number | null = getRtpHeaderLength(rtpPacket);
    if (headerLen === null) {
      throw new Error("Invalid RTP packet header for SRTP protect.");
    }

    const seq: number = rtpPacket.readUInt16BE(2);
    const ssrc: number = rtpPacket.readUInt32BE(8);

    let packetRoc: number = this.roc;
    if (!this.initialized) {
      this.initialized = true;
      this.s_l = seq;
    } else if (seq < this.s_l && this.s_l - seq > 0x8000) {
      // 16-bit sequence number rolled over 65535 -> 0
      packetRoc = (this.roc + 1) >>> 0;
      this.roc = packetRoc;
      this.s_l = seq;
    } else if (seq > this.s_l && seq - this.s_l <= 0x8000) {
      this.s_l = seq;
    } else if (seq > this.s_l && seq - this.s_l > 0x8000 && this.roc > 0) {
      // Out-of-order send from previous ROC window
      packetRoc = (this.roc - 1) >>> 0;
    }

    const header: Buffer = rtpPacket.subarray(0, headerLen);
    const plaintextPayload: Buffer = rtpPacket.subarray(headerLen);
    const encryptedPayload: Buffer = aesCmCrypt(
      this.sessionKeys.sessionEncKey,
      this.sessionKeys.sessionSalt,
      ssrc,
      packetRoc,
      seq,
      plaintextPayload,
    );

    const authenticatedPortion: Buffer = Buffer.concat([
      header,
      encryptedPayload,
    ]);
    const authTag: Buffer = this.computeAuthTag(
      authenticatedPortion,
      packetRoc,
    );

    return Buffer.concat([authenticatedPortion, authTag]);
  }

  /**
   * Verifies replay protection and HMAC-SHA1 auth tag, then decrypts an incoming SRTP packet.
   * Returns null if authentication fails or packet is replayed/malformed.
   */
  public unprotect(srtpPacket: Buffer): Buffer | null {
    if (srtpPacket.length < 12 + this.authTagLen) {
      return null;
    }

    const authenticatedPortion: Buffer = srtpPacket.subarray(
      0,
      srtpPacket.length - this.authTagLen,
    );
    const receivedTag: Buffer = srtpPacket.subarray(
      srtpPacket.length - this.authTagLen,
    );

    const headerLen: number | null = getRtpHeaderLength(authenticatedPortion);
    if (headerLen === null) {
      return null;
    }

    const seq: number = authenticatedPortion.readUInt16BE(2);
    const ssrc: number = authenticatedPortion.readUInt32BE(8);

    // RFC 3711 Appendix A: estimate candidate ROC `v`
    let candidateRoc: number = this.roc;
    if (this.initialized) {
      if (this.s_l < 0x8000) {
        if (seq - this.s_l > 0x8000) {
          if (this.roc === 0) {
            return null;
          }
          candidateRoc = (this.roc - 1) >>> 0;
        } else {
          candidateRoc = this.roc;
        }
      } else if (this.s_l - 0x8000 > seq) {
        candidateRoc = (this.roc + 1) >>> 0;
      } else {
        candidateRoc = this.roc;
      }
    }

    const candidateIndex: bigint = (BigInt(candidateRoc) << 16n) | BigInt(seq);
    const highestIndex: bigint = (BigInt(this.roc) << 16n) | BigInt(this.s_l);

    let delta: bigint = 0n;
    if (this.initialized) {
      delta = candidateIndex - highestIndex;
      if (delta <= -REPLAY_WINDOW_SIZE) {
        return null; // Too old (outside 64-packet replay window)
      }
      if (delta <= 0n) {
        const bitOffset: bigint = -delta;
        if ((this.replayWindow & (1n << bitOffset)) !== 0n) {
          return null; // Duplicate replay packet
        }
      }
    }

    // Verify HMAC-SHA1 tag before decrypting or updating replay state.
    const expectedTag: Buffer = this.computeAuthTag(
      authenticatedPortion,
      candidateRoc,
    );
    if (
      expectedTag.length !== receivedTag.length ||
      !crypto.timingSafeEqual(expectedTag, receivedTag)
    ) {
      return null;
    }

    // Update replay window & ROC state only after authentication succeeds.
    if (!this.initialized) {
      this.initialized = true;
      this.roc = candidateRoc;
      this.s_l = seq;
      this.replayWindow = 1n;
    } else if (delta > 0n) {
      if (delta >= REPLAY_WINDOW_SIZE) {
        this.replayWindow = 1n;
      } else {
        this.replayWindow =
          ((this.replayWindow << delta) | 1n) & REPLAY_WINDOW_MASK;
      }
      this.roc = candidateRoc;
      this.s_l = seq;
    } else {
      const bitOffset: bigint = -delta;
      this.replayWindow |= 1n << bitOffset;
    }

    const header: Buffer = authenticatedPortion.subarray(0, headerLen);
    const encryptedPayload: Buffer = authenticatedPortion.subarray(headerLen);
    const decryptedPayload: Buffer = aesCmCrypt(
      this.sessionKeys.sessionEncKey,
      this.sessionKeys.sessionSalt,
      ssrc,
      candidateRoc,
      seq,
      encryptedPayload,
    );

    return Buffer.concat([header, decryptedPayload]);
  }
}
