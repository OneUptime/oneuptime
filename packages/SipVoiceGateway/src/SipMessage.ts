/*
 * PURE-NODE RFC 3261 SIP MESSAGE PARSER, SERIALIZER & STREAM FRAMER.
 */

export interface SipMessage {
  isResponse: boolean;
  method?: string | undefined;
  requestUri?: string | undefined;
  statusCode?: number | undefined;
  reasonPhrase?: string | undefined;
  headers: Record<string, Array<string>>;
  body: string;
}

const COMPACT_HEADER_MAP: Readonly<Record<string, string>> = {
  v: "via",
  f: "from",
  t: "to",
  i: "call-id",
  m: "contact",
  l: "content-length",
  c: "content-type",
};

const RESPONSE_START_PATTERN: RegExp = /^SIP\/2\.0\s+(\d{3})\s*(.*)$/i;
const REQUEST_START_PATTERN: RegExp = /^([A-Z]+)\s+(\S+)\s+SIP\/2\.0$/i;
const TAG_PARAM_PATTERN: RegExp = /;\s*tag=([^;\s>]+)/i;
const CSEQ_PATTERN: RegExp = /^(\d+)\s+([A-Z]+)/i;
const CONTENT_LENGTH_HEADER_PATTERN: RegExp =
  /^(?:content-length|l)\s*:\s*(\d+)/im;

export function getSipHeader(
  msg: SipMessage,
  name: string,
): string | undefined {
  const vals: Array<string> | undefined = msg.headers[name.toLowerCase()];
  return vals && vals.length > 0 ? vals[0] : undefined;
}

export function extractTagFromHeader(headerValue: string | undefined): string {
  if (!headerValue) {
    return "";
  }

  const match: RegExpExecArray | null = TAG_PARAM_PATTERN.exec(headerValue);
  return match ? match[1]!.trim() : "";
}

export function parseCSeqHeader(
  headerValue: string | undefined,
): { seq: number; method: string } | null {
  if (!headerValue) {
    return null;
  }

  const match: RegExpExecArray | null = CSEQ_PATTERN.exec(headerValue.trim());

  if (!match) {
    return null;
  }

  return {
    seq: Number(match[1]!),
    method: match[2]!.toUpperCase(),
  };
}

export function parseSipMessage(raw: Buffer | string): SipMessage {
  const text: string = typeof raw === "string" ? raw : raw.toString("utf8");
  const sepIdx: number = text.indexOf("\r\n\r\n");
  const altSepIdx: number = sepIdx === -1 ? text.indexOf("\n\n") : -1;
  const headerPart: string =
    sepIdx !== -1
      ? text.slice(0, sepIdx)
      : altSepIdx !== -1
        ? text.slice(0, altSepIdx)
        : text;
  const bodyPart: string =
    sepIdx !== -1
      ? text.slice(sepIdx + 4)
      : altSepIdx !== -1
        ? text.slice(altSepIdx + 2)
        : "";

  const lines: Array<string> = headerPart.split(/\r?\n/);
  const startLine: string = (lines[0] || "").trim();
  const headers: Record<string, Array<string>> = {};

  for (let i: number = 1; i < lines.length; i++) {
    const line: string = lines[i]!;
    const colonIdx: number = line.indexOf(":");

    if (colonIdx <= 0) {
      continue;
    }

    const rawName: string = line.slice(0, colonIdx).trim().toLowerCase();
    const canonicalName: string = COMPACT_HEADER_MAP[rawName] || rawName;
    const value: string = line.slice(colonIdx + 1).trim();

    if (!headers[canonicalName]) {
      headers[canonicalName] = [];
    }

    headers[canonicalName]!.push(value);
  }

  const contentLengthStr: string | undefined = headers["content-length"]?.[0];
  let body: string = bodyPart;

  if (contentLengthStr !== undefined) {
    const expectedLen: number = Number(contentLengthStr);
    if (Number.isInteger(expectedLen) && expectedLen >= 0) {
      body = Buffer.from(bodyPart, "utf8")
        .subarray(0, expectedLen)
        .toString("utf8");
    }
  }

  const respMatch: RegExpExecArray | null =
    RESPONSE_START_PATTERN.exec(startLine);

  if (respMatch) {
    return {
      isResponse: true,
      statusCode: Number(respMatch[1]!),
      reasonPhrase: (respMatch[2] || "").trim(),
      headers,
      body,
    };
  }

  const reqMatch: RegExpExecArray | null =
    REQUEST_START_PATTERN.exec(startLine);

  if (reqMatch) {
    return {
      isResponse: false,
      method: reqMatch[1]!.toUpperCase(),
      requestUri: reqMatch[2]!,
      headers,
      body,
    };
  }

  throw new Error(`Invalid SIP start line: "${startLine.slice(0, 80)}"`);
}

export function serializeSipRequest(data: {
  method: string;
  requestUri: string;
  headers: Array<[string, string]>;
  body?: string | undefined;
}): Buffer {
  const bodyBuf: Buffer = Buffer.from(data.body || "", "utf8");
  const lines: Array<string> = [`${data.method} ${data.requestUri} SIP/2.0`];

  let hasContentLength: boolean = false;

  for (const [k, v] of data.headers) {
    if (k.toLowerCase() === "content-length") {
      hasContentLength = true;
    }
    lines.push(`${k}: ${v}`);
  }

  if (!hasContentLength) {
    lines.push(`Content-Length: ${bodyBuf.length}`);
  }

  const headBuf: Buffer = Buffer.from(`${lines.join("\r\n")}\r\n\r\n`, "utf8");
  return bodyBuf.length > 0 ? Buffer.concat([headBuf, bodyBuf]) : headBuf;
}

export function serializeSipResponse(data: {
  statusCode: number;
  reasonPhrase: string;
  headers: Array<[string, string]>;
  body?: string | undefined;
}): Buffer {
  const bodyBuf: Buffer = Buffer.from(data.body || "", "utf8");
  const lines: Array<string> = [
    `SIP/2.0 ${data.statusCode} ${data.reasonPhrase}`,
  ];

  let hasContentLength: boolean = false;

  for (const [k, v] of data.headers) {
    if (k.toLowerCase() === "content-length") {
      hasContentLength = true;
    }
    lines.push(`${k}: ${v}`);
  }

  if (!hasContentLength) {
    lines.push(`Content-Length: ${bodyBuf.length}`);
  }

  const headBuf: Buffer = Buffer.from(`${lines.join("\r\n")}\r\n\r\n`, "utf8");
  return bodyBuf.length > 0 ? Buffer.concat([headBuf, bodyBuf]) : headBuf;
}

export function extractSipStreamMessages(buffer: Buffer): {
  messages: Array<SipMessage>;
  remainder: Buffer;
} {
  const messages: Array<SipMessage> = [];
  let offset: number = 0;

  while (offset < buffer.length) {
    // Skip leading CRLF keep-alive pings per RFC 5626.
    while (
      offset < buffer.length &&
      (buffer[offset] === 0x0d || buffer[offset] === 0x0a)
    ) {
      offset++;
    }

    if (offset >= buffer.length) {
      break;
    }

    const sepIdx: number = buffer.indexOf("\r\n\r\n", offset, "utf8");

    if (sepIdx === -1) {
      break;
    }

    const headText: string = buffer.subarray(offset, sepIdx).toString("utf8");
    const clMatch: RegExpExecArray | null =
      CONTENT_LENGTH_HEADER_PATTERN.exec(headText);
    const contentLength: number = clMatch ? Number(clMatch[1]!) : 0;
    const totalEnd: number = sepIdx + 4 + contentLength;

    if (totalEnd > buffer.length) {
      break;
    }

    const rawMsg: Buffer = buffer.subarray(offset, totalEnd);
    messages.push(parseSipMessage(rawMsg));
    offset = totalEnd;
  }

  const remainder: Buffer =
    offset >= buffer.length
      ? Buffer.alloc(0)
      : Buffer.from(buffer.subarray(offset));

  return { messages, remainder };
}
