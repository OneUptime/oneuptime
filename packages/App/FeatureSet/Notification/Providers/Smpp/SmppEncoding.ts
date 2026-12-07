import crypto from "crypto";

/*
 * SMPP v3.4 CHARACTER ENCODING & UDH MULTIPART SEGMENTATION.
 *
 * - GSM 03.38 (GSM-7) unpacked septets (data_coding = 0x00):
 *     Single SMS: up to 160 septets.
 *     Multipart with 6-byte UDH (05 00 03 <ref> <total> <seq>): up to 153 septets/part.
 *     Never splits an [0x1B, ext] escape pair across segment boundaries.
 * - UCS-2 / UTF-16BE (data_coding = 0x08):
 *     Single SMS: up to 70 UTF-16 code units (140 bytes).
 *     Multipart with 6-byte UDH: up to 67 UTF-16 code units (134 bytes) per part.
 *     Never splits a UTF-16 surrogate pair across segment boundaries.
 */

export const SMPP_DATA_CODING_GSM7: number = 0x00;
export const SMPP_DATA_CODING_UCS2: number = 0x08;
export const SMPP_ESM_CLASS_DEFAULT: number = 0x00;
export const SMPP_ESM_CLASS_UDHI: number = 0x40;

const GSM7_SINGLE_LIMIT: number = 160;
const GSM7_MULTIPART_LIMIT: number = 153;
const UCS2_SINGLE_UNITS: number = 70;
const UCS2_MULTIPART_UNITS: number = 67;
const GSM7_ESCAPE_BYTE: number = 0x1b;

// Complete GSM 03.38 7-bit default alphabet (positions 0x00..0x7F).
const GSM7_BASIC_CHARS: string =
  "@£$¥èéùìòÇ\nØø\rÅå" +
  "Δ_ΦΓΛΩΠΨΣΘΞ\x1BÆæßÉ" +
  " !\"#¤%&'()*+,-./" +
  "0123456789:;<=>?" +
  "¡ABCDEFGHIJKLMNO" +
  "PQRSTUVWXYZÄÖÑÜ§" +
  "¿abcdefghijklmno" +
  "pqrstuvwxyzäöñüà";

const GSM7_BASIC_MAP: Map<string, number> = new Map();

for (let i: number = 0; i < GSM7_BASIC_CHARS.length; i++) {
  if (i !== GSM7_ESCAPE_BYTE) {
    GSM7_BASIC_MAP.set(GSM7_BASIC_CHARS[i]!, i);
  }
}

// Complete GSM 03.38 extension table (prefixed with 0x1B).
const GSM7_EXTENSION_MAP: ReadonlyMap<string, number> = new Map<string, number>(
  [
    ["\f", 0x0a],
    ["^", 0x14],
    ["{", 0x28],
    ["}", 0x29],
    ["\\", 0x2f],
    ["[", 0x3c],
    ["~", 0x3d],
    ["]", 0x3e],
    ["|", 0x40],
    ["€", 0x65],
  ],
);

export interface SmppEncodedMessage {
  encoding: "gsm7" | "ucs2";
  dataCoding: number;
  esmClass: number;
  segments: Array<Buffer>;
}

export function canEncodeGsm7(text: string): boolean {
  for (const ch of text) {
    if (!GSM7_BASIC_MAP.has(ch) && !GSM7_EXTENSION_MAP.has(ch)) {
      return false;
    }
  }

  return true;
}

export function encodeGsm7Char(ch: string): Array<number> | null {
  const basic: number | undefined = GSM7_BASIC_MAP.get(ch);

  if (basic !== undefined) {
    return [basic];
  }

  const ext: number | undefined = GSM7_EXTENSION_MAP.get(ch);

  if (ext !== undefined) {
    return [GSM7_ESCAPE_BYTE, ext];
  }

  return null;
}

export function encodeGsm7(text: string): Buffer {
  const bytes: Array<number> = [];

  for (const ch of text) {
    const encoded: Array<number> | null = encodeGsm7Char(ch);

    if (!encoded) {
      throw new Error(`Character "${ch}" is not in the GSM-7 alphabet.`);
    }

    for (const b of encoded) {
      bytes.push(b);
    }
  }

  return Buffer.from(bytes);
}

export function encodeUcs2(text: string): Buffer {
  // UTF-16BE: 2 bytes per UTF-16 code unit, big-endian.
  const buf: Buffer = Buffer.alloc(text.length * 2);

  for (let i: number = 0; i < text.length; i++) {
    buf.writeUInt16BE(text.charCodeAt(i), i * 2);
  }

  return buf;
}

function buildConcatUdh(
  refByte: number,
  totalParts: number,
  partNumber: number,
): Buffer {
  return Buffer.from([
    0x05, // UDH length (5 bytes following)
    0x00, // IEI: Concatenated short messages, 8-bit reference number
    0x03, // IEDL: 3 bytes
    refByte & 0xff,
    totalParts & 0xff,
    partNumber & 0xff,
  ]);
}

function splitGsm7IntoParts(text: string): Array<Buffer> {
  const parts: Array<Buffer> = [];
  let current: Array<number> = [];

  for (const ch of text) {
    const encoded: Array<number> = encodeGsm7Char(ch)!;

    if (
      current.length + encoded.length > GSM7_MULTIPART_LIMIT &&
      current.length > 0
    ) {
      parts.push(Buffer.from(current));
      current = [];
    }

    for (const b of encoded) {
      current.push(b);
    }
  }

  if (current.length > 0 || parts.length === 0) {
    parts.push(Buffer.from(current));
  }

  return parts;
}

function splitUcs2IntoParts(text: string): Array<Buffer> {
  const parts: Array<Buffer> = [];
  let currentUnits: Array<number> = [];

  let i: number = 0;

  while (i < text.length) {
    const codeUnit: number = text.charCodeAt(i);
    const isHighSurrogate: boolean =
      codeUnit >= 0xd800 && codeUnit <= 0xdbff && i + 1 < text.length;
    const neededUnits: number = isHighSurrogate ? 2 : 1;

    if (
      currentUnits.length + neededUnits > UCS2_MULTIPART_UNITS &&
      currentUnits.length > 0
    ) {
      parts.push(unitsToUcs2Buffer(currentUnits));
      currentUnits = [];
    }

    currentUnits.push(codeUnit);

    if (isHighSurrogate) {
      currentUnits.push(text.charCodeAt(i + 1));
      i += 2;
    } else {
      i += 1;
    }
  }

  if (currentUnits.length > 0 || parts.length === 0) {
    parts.push(unitsToUcs2Buffer(currentUnits));
  }

  return parts;
}

function unitsToUcs2Buffer(units: Array<number>): Buffer {
  const buf: Buffer = Buffer.alloc(units.length * 2);

  for (let idx: number = 0; idx < units.length; idx++) {
    buf.writeUInt16BE(units[idx]!, idx * 2);
  }

  return buf;
}

export function segmentSmsMessage(
  text: string,
  referenceByte?: number | undefined,
): SmppEncodedMessage {
  const safeText: string = text ?? "";
  const ref: number =
    referenceByte !== undefined
      ? referenceByte & 0xff
      : crypto.randomBytes(1)[0]!;

  if (canEncodeGsm7(safeText)) {
    const fullGsm7: Buffer = encodeGsm7(safeText);

    if (fullGsm7.length <= GSM7_SINGLE_LIMIT) {
      return {
        encoding: "gsm7",
        dataCoding: SMPP_DATA_CODING_GSM7,
        esmClass: SMPP_ESM_CLASS_DEFAULT,
        segments: [fullGsm7],
      };
    }

    const rawParts: Array<Buffer> = splitGsm7IntoParts(safeText).slice(0, 255);
    const total: number = rawParts.length;
    const segments: Array<Buffer> = rawParts.map(
      (part: Buffer, idx: number): Buffer => {
        return Buffer.concat([buildConcatUdh(ref, total, idx + 1), part]);
      },
    );

    return {
      encoding: "gsm7",
      dataCoding: SMPP_DATA_CODING_GSM7,
      esmClass: SMPP_ESM_CLASS_UDHI,
      segments,
    };
  }

  if (safeText.length <= UCS2_SINGLE_UNITS) {
    return {
      encoding: "ucs2",
      dataCoding: SMPP_DATA_CODING_UCS2,
      esmClass: SMPP_ESM_CLASS_DEFAULT,
      segments: [encodeUcs2(safeText)],
    };
  }

  const rawParts: Array<Buffer> = splitUcs2IntoParts(safeText).slice(0, 255);
  const total: number = rawParts.length;
  const segments: Array<Buffer> = rawParts.map(
    (part: Buffer, idx: number): Buffer => {
      return Buffer.concat([buildConcatUdh(ref, total, idx + 1), part]);
    },
  );

  return {
    encoding: "ucs2",
    dataCoding: SMPP_DATA_CODING_UCS2,
    esmClass: SMPP_ESM_CLASS_UDHI,
    segments,
  };
}
