import BadDataException from "Common/Types/Exception/BadDataException";

/*
 * PURE-NODE BINARY SMPP v3.4 PDU ENCODER & DECODER (no external packages).
 *
 * Frame layout (SMPP v3.4 Section 3.2):
 *   Bytes 0..3:  command_length  (UInt32BE, includes 16-byte header)
 *   Bytes 4..7:  command_id      (UInt32BE)
 *   Bytes 8..11: command_status  (UInt32BE)
 *   Bytes 12..15: sequence_number (UInt32BE)
 *   Bytes 16..N: body (mandatory fields + optional TLVs)
 */

export const SMPP_HEADER_LENGTH: number = 16;
export const SMPP_INTERFACE_VERSION_34: number = 0x34;
export const SMPP_MAX_PDU_LENGTH: number = 65_536;

export enum SmppCommandId {
  GenericNack = 0x80000000,
  BindReceiver = 0x00000001,
  BindReceiverResp = 0x80000001,
  BindTransmitter = 0x00000002,
  BindTransmitterResp = 0x80000002,
  SubmitSm = 0x00000004,
  SubmitSmResp = 0x80000004,
  DeliverSm = 0x00000005,
  DeliverSmResp = 0x80000005,
  Unbind = 0x00000006,
  UnbindResp = 0x80000006,
  BindTransceiver = 0x00000009,
  BindTransceiverResp = 0x80000009,
  EnquireLink = 0x00000015,
  EnquireLinkResp = 0x80000015,
}

export enum SmppCommandStatus {
  ESME_ROK = 0x00000000,
  ESME_RINVMSGLEN = 0x00000001,
  ESME_RINVCMDLEN = 0x00000002,
  ESME_RINVCMDID = 0x00000003,
  ESME_RINVBNDSTS = 0x00000004,
  ESME_RALYBND = 0x00000005,
  ESME_RINVPRTFLG = 0x00000006,
  ESME_RINVREGDLVFLG = 0x00000007,
  ESME_RSYSERR = 0x00000008,
  ESME_RINVSRCADR = 0x0000000a,
  ESME_RINVDSTADR = 0x0000000b,
  ESME_RINVMSGID = 0x0000000c,
  ESME_RBINDFAIL = 0x0000000d,
  ESME_RINVPASWD = 0x0000000e,
  ESME_RINVSYSID = 0x0000000f,
  ESME_RMSGQFUL = 0x00000014,
  ESME_RINVSYSTYP = 0x00000053,
  ESME_RSUBMITFAIL = 0x00000045,
  ESME_RTHROTTLED = 0x00000058,
}

export enum SmppTlvTag {
  ReceiptedMessageId = 0x001e,
  NetworkErrorCode = 0x0423,
  MessagePayload = 0x0424,
  MessageState = 0x0427,
}

export interface SmppTlv {
  tag: number;
  value: Buffer;
}

export interface SmppRawPdu {
  commandLength: number;
  commandId: number;
  commandStatus: number;
  sequenceNumber: number;
  body: Buffer;
}

export interface SmppBindParams {
  commandId:
    | SmppCommandId.BindTransceiver
    | SmppCommandId.BindTransmitter
    | SmppCommandId.BindReceiver;
  sequenceNumber: number;
  systemId: string;
  password: string;
  systemType?: string | undefined;
  interfaceVersion?: number | undefined;
  addrTon?: number | undefined;
  addrNpi?: number | undefined;
  addressRange?: string | undefined;
}

export interface SmppSubmitSmParams {
  sequenceNumber: number;
  serviceType?: string | undefined;
  sourceAddrTon: number;
  sourceAddrNpi: number;
  sourceAddr: string;
  destAddrTon: number;
  destAddrNpi: number;
  destAddr: string;
  esmClass: number;
  protocolId?: number | undefined;
  priorityFlag?: number | undefined;
  scheduleDeliveryTime?: string | undefined;
  validityPeriod?: string | undefined;
  registeredDelivery: number;
  replaceIfPresentFlag?: number | undefined;
  dataCoding: number;
  smDefaultMsgId?: number | undefined;
  shortMessage: Buffer;
  tlvs?: Array<SmppTlv> | undefined;
}

export interface SmppDeliverSm {
  serviceType: string;
  sourceAddrTon: number;
  sourceAddrNpi: number;
  sourceAddr: string;
  destAddrTon: number;
  destAddrNpi: number;
  destAddr: string;
  esmClass: number;
  protocolId: number;
  priorityFlag: number;
  scheduleDeliveryTime: string;
  validityPeriod: string;
  registeredDelivery: number;
  replaceIfPresentFlag: number;
  dataCoding: number;
  smDefaultMsgId: number;
  shortMessage: Buffer;
  tlvs: Map<number, Buffer>;
}

const STATUS_NAMES: Readonly<Record<number, string>> = {
  [SmppCommandStatus.ESME_ROK]: "ESME_ROK (No Error)",
  [SmppCommandStatus.ESME_RINVMSGLEN]:
    "ESME_RINVMSGLEN (Invalid Message Length)",
  [SmppCommandStatus.ESME_RINVCMDLEN]:
    "ESME_RINVCMDLEN (Invalid Command Length)",
  [SmppCommandStatus.ESME_RINVCMDID]: "ESME_RINVCMDID (Invalid Command ID)",
  [SmppCommandStatus.ESME_RINVBNDSTS]:
    "ESME_RINVBNDSTS (Incorrect Bind Status)",
  [SmppCommandStatus.ESME_RALYBND]: "ESME_RALYBND (Already Bound)",
  [SmppCommandStatus.ESME_RINVPRTFLG]:
    "ESME_RINVPRTFLG (Invalid Priority Flag)",
  [SmppCommandStatus.ESME_RINVREGDLVFLG]:
    "ESME_RINVREGDLVFLG (Invalid Registered Delivery Flag)",
  [SmppCommandStatus.ESME_RSYSERR]: "ESME_RSYSERR (SMSC System Error)",
  [SmppCommandStatus.ESME_RINVSRCADR]:
    "ESME_RINVSRCADR (Invalid Source Address)",
  [SmppCommandStatus.ESME_RINVDSTADR]:
    "ESME_RINVDSTADR (Invalid Destination Address)",
  [SmppCommandStatus.ESME_RINVMSGID]: "ESME_RINVMSGID (Invalid Message ID)",
  [SmppCommandStatus.ESME_RBINDFAIL]: "ESME_RBINDFAIL (Bind Failed)",
  [SmppCommandStatus.ESME_RINVPASWD]: "ESME_RINVPASWD (Invalid Password)",
  [SmppCommandStatus.ESME_RINVSYSID]: "ESME_RINVSYSID (Invalid System ID)",
  [SmppCommandStatus.ESME_RMSGQFUL]: "ESME_RMSGQFUL (Message Queue Full)",
  [SmppCommandStatus.ESME_RINVSYSTYP]: "ESME_RINVSYSTYP (Invalid System Type)",
  [SmppCommandStatus.ESME_RSUBMITFAIL]: "ESME_RSUBMITFAIL (submit_sm Failed)",
  [SmppCommandStatus.ESME_RTHROTTLED]:
    "ESME_RTHROTTLED (Throttling Error — Rate Limit Exceeded)",
};

export function describeSmppStatus(status: number): string {
  const known: string | undefined = STATUS_NAMES[status];

  if (known) {
    return known;
  }

  return `0x${(status >>> 0).toString(16).padStart(8, "0")}`;
}

export function isRetryableSmppStatus(status: number): boolean {
  return (
    status === SmppCommandStatus.ESME_RTHROTTLED ||
    status === SmppCommandStatus.ESME_RMSGQFUL ||
    status === SmppCommandStatus.ESME_RSYSERR ||
    status === SmppCommandStatus.ESME_RSUBMITFAIL
  );
}

export function encodeCString(value: string): Buffer {
  const sanitized: string = (value || "").replace(/\0/g, "");
  return Buffer.concat([Buffer.from(sanitized, "ascii"), Buffer.from([0x00])]);
}

export function readCString(
  buf: Buffer,
  offset: number,
): { value: string; nextOffset: number } {
  const nullIndex: number = buf.indexOf(0x00, offset);

  if (nullIndex === -1) {
    return {
      value: buf.subarray(offset).toString("ascii"),
      nextOffset: buf.length,
    };
  }

  return {
    value: buf.subarray(offset, nullIndex).toString("ascii"),
    nextOffset: nullIndex + 1,
  };
}

export function encodeTlv(tlv: SmppTlv): Buffer {
  const header: Buffer = Buffer.alloc(4);
  header.writeUInt16BE(tlv.tag & 0xffff, 0);
  header.writeUInt16BE(tlv.value.length & 0xffff, 2);
  return Buffer.concat([header, tlv.value]);
}

export function decodeTlvs(
  buf: Buffer,
  startOffset: number,
): Map<number, Buffer> {
  const tlvs: Map<number, Buffer> = new Map();
  let offset: number = startOffset;

  while (offset + 4 <= buf.length) {
    const tag: number = buf.readUInt16BE(offset);
    const length: number = buf.readUInt16BE(offset + 2);
    offset += 4;

    if (offset + length > buf.length) {
      break;
    }

    tlvs.set(tag, Buffer.from(buf.subarray(offset, offset + length)));
    offset += length;
  }

  return tlvs;
}

export function encodePdu(
  commandId: number,
  commandStatus: number,
  sequenceNumber: number,
  body: Buffer = Buffer.alloc(0),
): Buffer {
  const commandLength: number = SMPP_HEADER_LENGTH + body.length;
  const header: Buffer = Buffer.alloc(SMPP_HEADER_LENGTH);
  header.writeUInt32BE(commandLength >>> 0, 0);
  header.writeUInt32BE(commandId >>> 0, 4);
  header.writeUInt32BE(commandStatus >>> 0, 8);
  header.writeUInt32BE(sequenceNumber >>> 0, 12);
  return body.length > 0 ? Buffer.concat([header, body]) : header;
}

export function extractFramesFromBuffer(buffer: Buffer): {
  frames: Array<SmppRawPdu>;
  remainder: Buffer;
} {
  const frames: Array<SmppRawPdu> = [];
  let offset: number = 0;

  while (offset + SMPP_HEADER_LENGTH <= buffer.length) {
    const commandLength: number = buffer.readUInt32BE(offset);

    if (
      commandLength < SMPP_HEADER_LENGTH ||
      commandLength > SMPP_MAX_PDU_LENGTH
    ) {
      throw new BadDataException(
        `SMPP: Invalid PDU command_length (${commandLength}).`,
      );
    }

    if (offset + commandLength > buffer.length) {
      break;
    }

    const commandId: number = buffer.readUInt32BE(offset + 4);
    const commandStatus: number = buffer.readUInt32BE(offset + 8);
    const sequenceNumber: number = buffer.readUInt32BE(offset + 12);
    const body: Buffer = Buffer.from(
      buffer.subarray(offset + SMPP_HEADER_LENGTH, offset + commandLength),
    );

    frames.push({
      commandLength,
      commandId,
      commandStatus,
      sequenceNumber,
      body,
    });

    offset += commandLength;
  }

  const remainder: Buffer =
    offset === 0
      ? buffer
      : offset >= buffer.length
        ? Buffer.alloc(0)
        : Buffer.from(buffer.subarray(offset));

  return { frames, remainder };
}

export function encodeBindPdu(params: SmppBindParams): Buffer {
  const body: Buffer = Buffer.concat([
    encodeCString(params.systemId),
    encodeCString(params.password),
    encodeCString(params.systemType || ""),
    Buffer.from([
      (params.interfaceVersion ?? SMPP_INTERFACE_VERSION_34) & 0xff,
      (params.addrTon ?? 0) & 0xff,
      (params.addrNpi ?? 0) & 0xff,
    ]),
    encodeCString(params.addressRange || ""),
  ]);

  return encodePdu(params.commandId, 0, params.sequenceNumber, body);
}

export function decodeBindResp(body: Buffer): { systemId: string } {
  if (body.length === 0) {
    return { systemId: "" };
  }

  return { systemId: readCString(body, 0).value };
}

export function encodeSubmitSmPdu(params: SmppSubmitSmParams): Buffer {
  const shortMsg: Buffer = params.shortMessage;
  const usePayloadTlv: boolean = shortMsg.length > 254;
  const smLengthByte: number = usePayloadTlv ? 0 : shortMsg.length;

  const parts: Array<Buffer> = [
    encodeCString(params.serviceType || ""),
    Buffer.from([params.sourceAddrTon & 0xff, params.sourceAddrNpi & 0xff]),
    encodeCString(params.sourceAddr),
    Buffer.from([params.destAddrTon & 0xff, params.destAddrNpi & 0xff]),
    encodeCString(params.destAddr),
    Buffer.from([
      params.esmClass & 0xff,
      (params.protocolId ?? 0) & 0xff,
      (params.priorityFlag ?? 0) & 0xff,
    ]),
    encodeCString(params.scheduleDeliveryTime || ""),
    encodeCString(params.validityPeriod || ""),
    Buffer.from([
      params.registeredDelivery & 0xff,
      (params.replaceIfPresentFlag ?? 0) & 0xff,
      params.dataCoding & 0xff,
      (params.smDefaultMsgId ?? 0) & 0xff,
      smLengthByte & 0xff,
    ]),
  ];

  if (!usePayloadTlv && shortMsg.length > 0) {
    parts.push(shortMsg);
  }

  if (usePayloadTlv) {
    parts.push(
      encodeTlv({
        tag: SmppTlvTag.MessagePayload,
        value: shortMsg,
      }),
    );
  }

  if (params.tlvs && params.tlvs.length > 0) {
    for (const tlv of params.tlvs) {
      parts.push(encodeTlv(tlv));
    }
  }

  return encodePdu(
    SmppCommandId.SubmitSm,
    0,
    params.sequenceNumber,
    Buffer.concat(parts),
  );
}

export function decodeSubmitSmResp(body: Buffer): { messageId: string } {
  if (body.length === 0) {
    return { messageId: "" };
  }

  return { messageId: readCString(body, 0).value };
}

export function decodeDeliverSm(body: Buffer): SmppDeliverSm {
  let offset: number = 0;

  const serviceTypeRead: { value: string; nextOffset: number } = readCString(
    body,
    offset,
  );
  offset = serviceTypeRead.nextOffset;

  const sourceAddrTon: number = offset < body.length ? body[offset++]! : 0;
  const sourceAddrNpi: number = offset < body.length ? body[offset++]! : 0;
  const sourceAddrRead: { value: string; nextOffset: number } = readCString(
    body,
    offset,
  );
  offset = sourceAddrRead.nextOffset;

  const destAddrTon: number = offset < body.length ? body[offset++]! : 0;
  const destAddrNpi: number = offset < body.length ? body[offset++]! : 0;
  const destAddrRead: { value: string; nextOffset: number } = readCString(
    body,
    offset,
  );
  offset = destAddrRead.nextOffset;

  const esmClass: number = offset < body.length ? body[offset++]! : 0;
  const protocolId: number = offset < body.length ? body[offset++]! : 0;
  const priorityFlag: number = offset < body.length ? body[offset++]! : 0;

  const scheduleRead: { value: string; nextOffset: number } = readCString(
    body,
    offset,
  );
  offset = scheduleRead.nextOffset;

  const validityRead: { value: string; nextOffset: number } = readCString(
    body,
    offset,
  );
  offset = validityRead.nextOffset;

  const registeredDelivery: number = offset < body.length ? body[offset++]! : 0;
  const replaceIfPresentFlag: number =
    offset < body.length ? body[offset++]! : 0;
  const dataCoding: number = offset < body.length ? body[offset++]! : 0;
  const smDefaultMsgId: number = offset < body.length ? body[offset++]! : 0;
  const smLength: number = offset < body.length ? body[offset++]! : 0;

  const msgEnd: number = Math.min(offset + smLength, body.length);
  const shortMessage: Buffer = Buffer.from(body.subarray(offset, msgEnd));
  offset = msgEnd;

  const tlvs: Map<number, Buffer> = decodeTlvs(body, offset);

  return {
    serviceType: serviceTypeRead.value,
    sourceAddrTon,
    sourceAddrNpi,
    sourceAddr: sourceAddrRead.value,
    destAddrTon,
    destAddrNpi,
    destAddr: destAddrRead.value,
    esmClass,
    protocolId,
    priorityFlag,
    scheduleDeliveryTime: scheduleRead.value,
    validityPeriod: validityRead.value,
    registeredDelivery,
    replaceIfPresentFlag,
    dataCoding,
    smDefaultMsgId,
    shortMessage,
    tlvs,
  };
}

export function encodeDeliverSmResp(
  sequenceNumber: number,
  commandStatus: number = SmppCommandStatus.ESME_ROK,
): Buffer {
  // SMPP v3.4 §4.6.2: deliver_sm_resp contains a single NULL message_id byte.
  return encodePdu(
    SmppCommandId.DeliverSmResp,
    commandStatus,
    sequenceNumber,
    Buffer.from([0x00]),
  );
}

export function encodeEnquireLink(sequenceNumber: number): Buffer {
  return encodePdu(SmppCommandId.EnquireLink, 0, sequenceNumber);
}

export function encodeEnquireLinkResp(sequenceNumber: number): Buffer {
  return encodePdu(SmppCommandId.EnquireLinkResp, 0, sequenceNumber);
}

export function encodeUnbind(sequenceNumber: number): Buffer {
  return encodePdu(SmppCommandId.Unbind, 0, sequenceNumber);
}

export function encodeUnbindResp(sequenceNumber: number): Buffer {
  return encodePdu(SmppCommandId.UnbindResp, 0, sequenceNumber);
}

export function encodeGenericNack(
  sequenceNumber: number,
  commandStatus: number,
): Buffer {
  return encodePdu(SmppCommandId.GenericNack, commandStatus, sequenceNumber);
}
