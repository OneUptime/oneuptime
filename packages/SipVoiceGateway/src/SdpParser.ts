/*
 * RFC 4566 SDP (Session Description Protocol) OFFER/ANSWER BUILDER & PARSER.
 *
 * Negotiates G.711 PCMU (PT 0), PCMA (PT 8), and RFC 4733 telephone-event DTMF.
 */

export type NegotiatedCodec = "PCMU" | "PCMA";

export interface ParsedSdpAnswer {
  remoteIp: string;
  remoteRtpPort: number;
  codec: NegotiatedCodec;
  codecPayloadType: number;
  telephoneEventPayloadType: number | null;
}

const CONNECTION_IP4_PATTERN: RegExp = /^c=IN\s+IP4\s+([^\s/]+)/i;
const AUDIO_MEDIA_PATTERN: RegExp = /^m=audio\s+(\d+)\s+\S+\s+(.+)$/i;
const RTPMAP_PATTERN: RegExp = /^a=rtpmap:(\d+)\s+([^/\s]+)(?:\/(\d+))?/i;

export function buildSdpOffer(data: {
  localIp: string;
  localRtpPort: number;
  sessionId?: string | undefined;
  dtmfPayloadType?: number | undefined;
}): string {
  const sid: string = data.sessionId || String(Math.floor(Date.now() / 1000));
  const dtmfPt: number = data.dtmfPayloadType ?? 101;
  const lines: Array<string> = [
    "v=0",
    `o=oneuptime ${sid} ${sid} IN IP4 ${data.localIp}`,
    "s=OneUptime Alert Call",
    `c=IN IP4 ${data.localIp}`,
    "t=0 0",
    `m=audio ${data.localRtpPort} RTP/AVP 0 8 ${dtmfPt}`,
    "a=rtpmap:0 PCMU/8000",
    "a=rtpmap:8 PCMA/8000",
    `a=rtpmap:${dtmfPt} telephone-event/8000`,
    `a=fmtp:${dtmfPt} 0-15`,
    "a=ptime:20",
    "a=sendrecv",
    "",
  ];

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
  let mediaPayloadTypes: Array<number> = [];
  let inAudioSection: boolean = false;
  let telephoneEventPt: number | null = null;

  for (const line of lines) {
    if (line.startsWith("m=")) {
      const mMatch: RegExpExecArray | null = AUDIO_MEDIA_PATTERN.exec(line);
      if (mMatch) {
        inAudioSection = true;
        remoteRtpPort = Number(mMatch[1]!);
        mediaPayloadTypes = mMatch[2]!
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

  return {
    remoteIp,
    remoteRtpPort,
    codec,
    codecPayloadType,
    telephoneEventPayloadType: telephoneEventPt,
  };
}
