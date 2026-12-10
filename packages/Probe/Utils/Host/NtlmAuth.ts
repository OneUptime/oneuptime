import crypto from "crypto";

/*
 * Pure TypeScript NTLMv2 HTTP authentication helper for WinRM / WS-Man (#13572).
 *
 * Implements RFC 1320 MD4 in pure TypeScript so NTLMv2 works reliably on
 * OpenSSL 3 / Node 20+ without requiring `--openssl-legacy-provider` or native
 * addons. Credentials are never logged and are used strictly in memory.
 */

const NTLM_SIGNATURE: Buffer = Buffer.from("NTLMSSP\0", "ascii");

// Negotiate Unicode | Negotiate NTLM | Negotiate Extended Session Security (NTLMv2) | Request Target
const NTLM_TYPE1_FLAGS: number =
  0x00000001 | 0x00000004 | 0x00000200 | 0x00080000;
const NTLM_TYPE3_FLAGS: number = 0x00000001 | 0x00000200 | 0x00080000;

function rotl32(value: number, bits: number): number {
  return ((value << bits) | (value >>> (32 - bits))) >>> 0;
}

/*
 * RFC 1320 MD4 hash (required solely to compute the NTLM NT password hash
 * MD4(UTF16LE(password)) per MS-NLMP §3.3.2).
 */
export function md4(input: Buffer): Buffer {
  const bitLen: bigint = BigInt(input.length) * BigInt(8);
  const padZeroBytes: number = (55 - (input.length % 64) + 64) % 64;
  const padded: Buffer = Buffer.alloc(input.length + 1 + padZeroBytes + 8);
  input.copy(padded, 0);
  padded[input.length] = 0x80;
  padded.writeBigUInt64LE(bitLen, padded.length - 8);

  let a: number = 0x67452301;
  let b: number = 0xefcdab89;
  let c: number = 0x98badcfe;
  let d: number = 0x10325476;

  const x: Uint32Array = new Uint32Array(16);

  for (let offset: number = 0; offset < padded.length; offset += 64) {
    for (let i: number = 0; i < 16; i++) {
      x[i] = padded.readUInt32LE(offset + i * 4);
    }

    const aa: number = a;
    const bb: number = b;
    const cc: number = c;
    const dd: number = d;

    // Round 1
    const r1: Array<[number, number]> = [
      [0, 3],
      [1, 7],
      [2, 11],
      [3, 19],
      [4, 3],
      [5, 7],
      [6, 11],
      [7, 19],
      [8, 3],
      [9, 7],
      [10, 11],
      [11, 19],
      [12, 3],
      [13, 7],
      [14, 11],
      [15, 19],
    ];

    for (let i: number = 0; i < 16; i++) {
      const [k, s]: [number, number] = r1[i]!;
      const f: number = ((b & c) | (~b & d)) >>> 0;
      const next: number = rotl32((a + f + x[k]!) >>> 0, s);
      a = d;
      d = c;
      c = b;
      b = next;
    }

    // Round 2
    const r2: Array<[number, number]> = [
      [0, 3],
      [4, 5],
      [8, 9],
      [12, 13],
      [1, 3],
      [5, 5],
      [9, 9],
      [13, 13],
      [2, 3],
      [6, 5],
      [10, 9],
      [14, 13],
      [3, 3],
      [7, 5],
      [11, 9],
      [15, 13],
    ];

    for (let i: number = 0; i < 16; i++) {
      const [k, s]: [number, number] = r2[i]!;
      const g: number = ((b & c) | (b & d) | (c & d)) >>> 0;
      const next: number = rotl32((a + g + x[k]! + 0x5a827999) >>> 0, s);
      a = d;
      d = c;
      c = b;
      b = next;
    }

    // Round 3
    const r3: Array<[number, number]> = [
      [0, 3],
      [8, 9],
      [4, 11],
      [12, 15],
      [2, 3],
      [10, 9],
      [6, 11],
      [14, 15],
      [1, 3],
      [9, 9],
      [5, 11],
      [13, 15],
      [3, 3],
      [11, 9],
      [7, 11],
      [15, 15],
    ];

    for (let i: number = 0; i < 16; i++) {
      const [k, s]: [number, number] = r3[i]!;
      const h: number = (b ^ c ^ d) >>> 0;
      const next: number = rotl32((a + h + x[k]! + 0x6ed9eba1) >>> 0, s);
      a = d;
      d = c;
      c = b;
      b = next;
    }

    a = (a + aa) >>> 0;
    b = (b + bb) >>> 0;
    c = (c + cc) >>> 0;
    d = (d + dd) >>> 0;
  }

  const out: Buffer = Buffer.alloc(16);
  out.writeUInt32LE(a, 0);
  out.writeUInt32LE(b, 4);
  out.writeUInt32LE(c, 8);
  out.writeUInt32LE(d, 12);
  return out;
}

function hmacMd5(key: Buffer, data: Buffer): Buffer {
  return crypto.createHmac("md5", key).update(data).digest();
}

function utf16le(value: string): Buffer {
  return Buffer.from(value, "utf16le");
}

function writeSecurityBuffer(
  target: Buffer,
  offset: number,
  length: number,
  dataOffset: number,
): void {
  target.writeUInt16LE(length, offset);
  target.writeUInt16LE(length, offset + 2);
  target.writeUInt32LE(dataOffset, offset + 4);
}

export interface NtlmType2Challenge {
  serverChallenge: Buffer;
  flags: number;
  targetName: string;
  targetInfo: Buffer;
}

export function createNtlmType1Header(data?: {
  domain?: string | undefined;
  workstation?: string | undefined;
}): string {
  const domainBuf: Buffer = Buffer.from(
    (data?.domain || "").toUpperCase(),
    "ascii",
  );
  const workstationBuf: Buffer = Buffer.from(
    (data?.workstation || "ONEUPTIME").toUpperCase(),
    "ascii",
  );

  const headerSize: number = 32;
  const totalSize: number =
    headerSize + domainBuf.length + workstationBuf.length;
  const buf: Buffer = Buffer.alloc(totalSize);

  NTLM_SIGNATURE.copy(buf, 0);
  buf.writeUInt32LE(1, 8); // Type 1 (NEGOTIATE_MESSAGE)

  let flags: number = NTLM_TYPE1_FLAGS;

  if (domainBuf.length > 0) {
    flags |= 0x00001000; // NTLMSSP_NEGOTIATE_OEM_DOMAIN_SUPPLIED
  }

  if (workstationBuf.length > 0) {
    flags |= 0x00002000; // NTLMSSP_NEGOTIATE_OEM_WORKSTATION_SUPPLIED
  }

  buf.writeUInt32LE(flags >>> 0, 12);
  writeSecurityBuffer(buf, 16, domainBuf.length, headerSize);
  writeSecurityBuffer(
    buf,
    24,
    workstationBuf.length,
    headerSize + domainBuf.length,
  );

  domainBuf.copy(buf, headerSize);
  workstationBuf.copy(buf, headerSize + domainBuf.length);

  return `NTLM ${buf.toString("base64")}`;
}

export function extractNtlmTokenFromHeader(
  wwwAuthenticate: string | Array<string> | undefined,
): string | null {
  if (!wwwAuthenticate) {
    return null;
  }

  const values: Array<string> = Array.isArray(wwwAuthenticate)
    ? wwwAuthenticate
    : [wwwAuthenticate];

  for (const header of values) {
    for (const part of header.split(",")) {
      const trimmed: string = part.trim();

      if (trimmed.toUpperCase().startsWith("NTLM ")) {
        const token: string = trimmed.slice(5).trim();

        if (token.length > 0) {
          return token;
        }
      }
    }
  }

  return null;
}

export function parseNtlmType2Header(
  wwwAuthenticate: string | Array<string> | undefined,
): NtlmType2Challenge | null {
  const token: string | null = extractNtlmTokenFromHeader(wwwAuthenticate);

  if (!token) {
    return null;
  }

  const buf: Buffer = Buffer.from(token, "base64");

  if (buf.length < 32 || !buf.subarray(0, 8).equals(NTLM_SIGNATURE)) {
    return null;
  }

  const messageType: number = buf.readUInt32LE(8);

  if (messageType !== 2) {
    return null;
  }

  const targetNameLen: number = buf.readUInt16LE(12);
  const targetNameOffset: number = buf.readUInt32LE(16);
  const flags: number = buf.readUInt32LE(20);
  const serverChallenge: Buffer = Buffer.from(buf.subarray(24, 32));

  let targetName: string = "";

  if (targetNameLen > 0 && targetNameOffset + targetNameLen <= buf.length) {
    targetName = buf
      .subarray(targetNameOffset, targetNameOffset + targetNameLen)
      .toString(flags & 0x00000001 ? "utf16le" : "ascii");
  }

  let targetInfo: Buffer = Buffer.alloc(0);

  if (buf.length >= 48) {
    const targetInfoLen: number = buf.readUInt16LE(40);
    const targetInfoOffset: number = buf.readUInt32LE(44);

    if (targetInfoLen > 0 && targetInfoOffset + targetInfoLen <= buf.length) {
      targetInfo = Buffer.from(
        buf.subarray(targetInfoOffset, targetInfoOffset + targetInfoLen),
      );
    }
  }

  return {
    serverChallenge,
    flags,
    targetName,
    targetInfo,
  };
}

function getWindowsFileTime(nowMs: number): Buffer {
  // 100-nanosecond intervals since January 1, 1601 UTC.
  const epochDiffMs: bigint = BigInt("11644473600000");
  const ticks: bigint =
    (BigInt(Math.round(nowMs)) + epochDiffMs) * BigInt(10000);
  const out: Buffer = Buffer.alloc(8);
  out.writeBigUInt64LE(ticks, 0);
  return out;
}

export function splitDomainAndUsername(
  rawUsername: string,
  explicitDomain?: string | undefined,
): { username: string; domain: string } {
  const trimmedUser: string = rawUsername.trim();
  const explicit: string = (explicitDomain || "").trim();

  if (trimmedUser.includes("\\")) {
    const slashIdx: number = trimmedUser.indexOf("\\");
    return {
      domain: explicit || trimmedUser.slice(0, slashIdx),
      username: trimmedUser.slice(slashIdx + 1),
    };
  }

  return {
    domain: explicit,
    username: trimmedUser,
  };
}

export function createNtlmType3Header(params: {
  username: string;
  password: string;
  domain?: string | undefined;
  workstation?: string | undefined;
  challenge: NtlmType2Challenge;
  clientChallenge?: Buffer | undefined;
  nowMs?: number | undefined;
}): string {
  const identity: { username: string; domain: string } = splitDomainAndUsername(
    params.username,
    params.domain,
  );
  const domain: string = identity.domain;
  const username: string = identity.username;
  const workstation: string = (params.workstation || "ONEUPTIME").toUpperCase();

  const ntHash: Buffer = md4(utf16le(params.password));
  const ntlmv2Key: Buffer = hmacMd5(
    ntHash,
    utf16le(username.toUpperCase() + domain),
  );

  const clientChallenge: Buffer =
    params.clientChallenge && params.clientChallenge.length === 8
      ? params.clientChallenge
      : crypto.randomBytes(8);
  const timestamp: Buffer = getWindowsFileTime(params.nowMs ?? Date.now());

  // NTLMv2 client blob (MS-NLMP §3.3.2)
  const blobHeader: Buffer = Buffer.alloc(28);
  blobHeader.writeUInt8(1, 0); // RespType
  blobHeader.writeUInt8(1, 1); // HiRespType
  blobHeader.writeUInt16LE(0, 2); // Reserved1
  blobHeader.writeUInt32LE(0, 4); // Reserved2
  timestamp.copy(blobHeader, 8);
  clientChallenge.copy(blobHeader, 16);
  blobHeader.writeUInt32LE(0, 24); // Reserved3

  const blobTrailer: Buffer = Buffer.alloc(4);
  const tempBlob: Buffer = Buffer.concat([
    blobHeader,
    params.challenge.targetInfo,
    blobTrailer,
  ]);

  const ntProofStr: Buffer = hmacMd5(
    ntlmv2Key,
    Buffer.concat([params.challenge.serverChallenge, tempBlob]),
  );
  const ntResponse: Buffer = Buffer.concat([ntProofStr, tempBlob]);

  const lmProof: Buffer = hmacMd5(
    ntlmv2Key,
    Buffer.concat([params.challenge.serverChallenge, clientChallenge]),
  );
  const lmResponse: Buffer = Buffer.concat([lmProof, clientChallenge]);

  const domainBuf: Buffer = utf16le(domain);
  const userBuf: Buffer = utf16le(username);
  const workstationBuf: Buffer = utf16le(workstation);
  const sessionKeyBuf: Buffer = Buffer.alloc(0);

  const headerSize: number = 64;
  let cursor: number = headerSize;

  const domainOffset: number = cursor;
  cursor += domainBuf.length;

  const userOffset: number = cursor;
  cursor += userBuf.length;

  const workstationOffset: number = cursor;
  cursor += workstationBuf.length;

  const lmOffset: number = cursor;
  cursor += lmResponse.length;

  const ntOffset: number = cursor;
  cursor += ntResponse.length;

  const sessionKeyOffset: number = cursor;
  cursor += sessionKeyBuf.length;

  const buf: Buffer = Buffer.alloc(cursor);
  NTLM_SIGNATURE.copy(buf, 0);
  buf.writeUInt32LE(3, 8); // Type 3 (AUTHENTICATE_MESSAGE)

  writeSecurityBuffer(buf, 12, lmResponse.length, lmOffset);
  writeSecurityBuffer(buf, 20, ntResponse.length, ntOffset);
  writeSecurityBuffer(buf, 28, domainBuf.length, domainOffset);
  writeSecurityBuffer(buf, 36, userBuf.length, userOffset);
  writeSecurityBuffer(buf, 44, workstationBuf.length, workstationOffset);
  writeSecurityBuffer(buf, 52, sessionKeyBuf.length, sessionKeyOffset);
  buf.writeUInt32LE(NTLM_TYPE3_FLAGS >>> 0, 60);

  domainBuf.copy(buf, domainOffset);
  userBuf.copy(buf, userOffset);
  workstationBuf.copy(buf, workstationOffset);
  lmResponse.copy(buf, lmOffset);
  ntResponse.copy(buf, ntOffset);

  return `NTLM ${buf.toString("base64")}`;
}
