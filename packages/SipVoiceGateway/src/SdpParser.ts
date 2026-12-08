import crypto from "crypto";
import {
  isSupportedSrtpSuite,
  SipSrtpMode,
  SRTP_KEY_MATERIAL_LENGTH,
  SRTP_MASTER_KEY_LENGTH,
  SrtpCryptoSuite,
} from "./SrtpContext";

/*
 * RFC 4566 SDP + RFC 4568 SDES-SRTP OFFER/ANSWER BUILDER & PARSER.
 *
 * Negotiates G.711 PCMU (PT 0), PCMA (PT 8), RFC 4733 telephone-event DTMF,
 * and optional/required SDES-SRTP (RTP/SAVP + a=crypto inline keys).
 */

export type NegotiatedCodec = "PCMU" | "PCMA";

export interface SdpCryptoAttribute {
  tag: number;
  suite: SrtpCryptoSuite;
  masterKey: Buffer;
  masterSalt: Buffer;
  inlineKeyMaterial: string;
}

export interface ParsedSdpAnswer {
  remoteIp: string;
  remoteRtpPort: number;
  codec: NegotiatedCodec;
  codecPayloadType: number;
  telephoneEventPayloadType: number | null;
  mediaProtocol: string;
  isSrtp: boolean;
  cryptoAttributes: Array<SdpCryptoAttribute>;
}

const CONNECTION_IP4_PATTERN: RegExp = /^c=IN\s+IP4\s+([^\s/]+)/i;
const AUDIO_MEDIA_PATTERN: RegExp = /^m=audio\s+(\d+)\s+(\S+)\s+(.+)$/i;
const RTPMAP_PATTERN: RegExp = /^a=rtpmap:(\d+)\s+([^/\s]+)(?:\/(\d+))?/i;
const CRYPTO_ATTR_PATTERN: RegExp =
  /^a=crypto:(\d+)\s+(\S+)\s+inline:([A-Za-z0-9+/=]+)(?:[|\s;].*)?$/i;

export function generateSdpCryptoAttribute(
  tag: number,
  suite: SrtpCryptoSuite,
): SdpCryptoAttribute {
  const keyMaterial: Buffer = crypto.randomBytes(SRTP_KEY_MATERIAL_LENGTH);
  return {
    tag,
    suite,
    masterKey: keyMaterial.subarray(0, SRTP_MASTER_KEY_LENGTH),
    masterSalt: keyMaterial.subarray(
      SRTP_MASTER_KEY_LENGTH,
      SRTP_KEY_MATERIAL_LENGTH,
    ),
    inlineKeyMaterial: keyMaterial.toString("base64"),
  };
}

export function generateDefaultSdesOffers(): Array<SdpCryptoAttribute> {
  return [
    generateSdpCryptoAttribute(1, "AES_CM_128_HMAC_SHA1_80"),
    generateSdpCryptoAttribute(2, "AES_CM_128_HMAC_SHA1_32"),
  ];
}

export function formatSdpCryptoLine(attr: SdpCryptoAttribute): string {
  return `a=crypto:${attr.tag} ${attr.suite} inline:${attr.inlineKeyMaterial}`;
}

export function parseSdpCryptoLine(line: string): SdpCryptoAttribute | null {
  const match: RegExpExecArray | null = CRYPTO_ATTR_PATTERN.exec(line.trim());
  if (!match) {
    return null;
  }

  const tag: number = Number(match[1]!);
  const suite: string = match[2]!.trim();
  const base64Key: string = match[3]!.trim();

  if (!Number.isInteger(tag) || tag < 1 || !isSupportedSrtpSuite(suite)) {
    return null;
  }

  const raw: Buffer = Buffer.from(base64Key, "base64");
  if (raw.length < SRTP_KEY_MATERIAL_LENGTH) {
    return null;
  }

  const keyMaterial: Buffer = raw.subarray(0, SRTP_KEY_MATERIAL_LENGTH);
  return {
    tag,
    suite,
    masterKey: Buffer.from(keyMaterial.subarray(0, SRTP_MASTER_KEY_LENGTH)),
    masterSalt: Buffer.from(
      keyMaterial.subarray(SRTP_MASTER_KEY_LENGTH, SRTP_KEY_MATERIAL_LENGTH),
    ),
    inlineKeyMaterial: keyMaterial.toString("base64"),
  };
}

export function buildSdpOffer(data: {
  localIp: string;
  localRtpPort: number;
  sessionId?: string | undefined;
  dtmfPayloadType?: number | undefined;
  srtpMode?: SipSrtpMode | undefined;
  cryptoAttributes?: Array<SdpCryptoAttribute> | undefined;
}): string {
  const sid: string = data.sessionId || String(Math.floor(Date.now() / 1000));
  const dtmfPt: number = data.dtmfPayloadType ?? 101;
  const srtpMode: SipSrtpMode = data.srtpMode || "off";
  const mediaProfile: string = srtpMode === "required" ? "RTP/SAVP" : "RTP/AVP";
  const cryptos: Array<SdpCryptoAttribute> =
    srtpMode !== "off" ? data.cryptoAttributes || [] : [];

  const lines: Array<string> = [
    "v=0",
    `o=oneuptime ${sid} ${sid} IN IP4 ${data.localIp}`,
    "s=OneUptime Alert Call",
    `c=IN IP4 ${data.localIp}`,
    "t=0 0",
    `m=audio ${data.localRtpPort} ${mediaProfile} 0 8 ${dtmfPt}`,
    "a=rtpmap:0 PCMU/8000",
    "a=rtpmap:8 PCMA/8000",
    `a=rtpmap:${dtmfPt} telephone-event/8000`,
    `a=fmtp:${dtmfPt} 0-15`,
  ];

  for (const attr of cryptos) {
    lines.push(formatSdpCryptoLine(attr));
  }

  lines.push("a=ptime:20", "a=sendrecv", "");

  return lines.join("\r\n");
}

export function parseSdpAnswer(sdp: string): ParsedSdpAnswer {
  const lines: Array<string> = (sdp || "")
    .split(/\r?\n/)
    .map((l: string): string => {
      return l.trim();
    });

  let remoteIp: string = "";
  let remoteRtpPort: number = 0;
  let mediaProtocol: string = "RTP/AVP";
  let mediaPayloadTypes: Array<number> = [];
  let inAudioSection: boolean = false;
  let telephoneEventPt: number | null = null;
  const cryptoAttributes: Array<SdpCryptoAttribute> = [];

  for (const line of lines) {
    if (line.startsWith("m=")) {
      const mMatch: RegExpExecArray | null = AUDIO_MEDIA_PATTERN.exec(line);
      if (mMatch) {
        inAudioSection = true;
        remoteRtpPort = Number(mMatch[1]!);
        mediaProtocol = mMatch[2]!.trim().toUpperCase();
        mediaPayloadTypes = mMatch[3]!
          .trim()
          .split(/\s+/)
          .map((pt: string): number => {
            return Number(pt);
          })
          .filter((n: number): boolean => {
            return Number.isInteger(n);
          });
      } else {
        inAudioSection = false;
      }
      continue;
    }

    const cMatch: RegExpExecArray | null = CONNECTION_IP4_PATTERN.exec(line);
    if (cMatch && (!remoteIp || inAudioSection)) {
      remoteIp = cMatch[1]!.trim();
      continue;
    }

    if (inAudioSection) {
      const rMatch: RegExpExecArray | null = RTPMAP_PATTERN.exec(line);
      if (rMatch && rMatch[2]!.toLowerCase() === "telephone-event") {
        telephoneEventPt = Number(rMatch[1]!);
        continue;
      }

      if (line.toLowerCase().startsWith("a=crypto:")) {
        const parsedCrypto: SdpCryptoAttribute | null =
          parseSdpCryptoLine(line);
        if (parsedCrypto) {
          cryptoAttributes.push(parsedCrypto);
        }
      }
    }
  }

  if (!remoteIp || !remoteRtpPort) {
    throw new Error("SDP answer is missing remote audio IP or RTP port.");
  }

  // Prefer whichever G.711 codec the remote PBX listed first (PCMU=0 or PCMA=8).
  let codec: NegotiatedCodec = "PCMU";
  let codecPayloadType: number = 0;

  for (const pt of mediaPayloadTypes) {
    if (pt === 0) {
      codec = "PCMU";
      codecPayloadType = 0;
      break;
    }

    if (pt === 8) {
      codec = "PCMA";
      codecPayloadType = 8;
      break;
    }
  }

  const isSrtp: boolean =
    mediaProtocol === "RTP/SAVP" ||
    mediaProtocol === "RTP/SAVPF" ||
    cryptoAttributes.length > 0;

  return {
    remoteIp,
    remoteRtpPort,
    codec,
    codecPayloadType,
    telephoneEventPayloadType: telephoneEventPt,
    mediaProtocol,
    isSrtp,
    cryptoAttributes,
  };
}
