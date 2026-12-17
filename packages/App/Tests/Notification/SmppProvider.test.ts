import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpiedFunction, SpyInstance } from "jest-mock";
import { execFileSync } from "child_process";
import dns from "dns";
import fs from "fs";
import net from "net";
import os from "os";
import path from "path";
import tls from "tls";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import SmsLogService from "Common/Server/Services/SmsLogService";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import SmppConnectionPool, {
  SmppSession,
} from "../../FeatureSet/Notification/Providers/Smpp/SmppConnectionPool";
import {
  handleSmppDeliveryReceipt,
  parseSmppDeliveryReceipt,
  ParsedSmppDlr,
  SMPP_ESM_CLASS_DELIVERY_RECEIPT,
} from "../../FeatureSet/Notification/Providers/Smpp/SmppDlrParser";
import {
  canEncodeGsm7,
  encodeGsm7,
  encodeUcs2,
  segmentSmsMessage,
  SMPP_DATA_CODING_GSM7,
  SMPP_DATA_CODING_UCS2,
  SMPP_ESM_CLASS_DEFAULT,
  SMPP_ESM_CLASS_UDHI,
  SmppEncodedMessage,
} from "../../FeatureSet/Notification/Providers/Smpp/SmppEncoding";
import {
  decodeDeliverSm,
  describeSmppStatus,
  encodeBindPdu,
  encodeCString,
  encodeDeliverSmResp,
  encodeEnquireLink,
  encodeEnquireLinkResp,
  encodePdu,
  encodeSubmitSmPdu,
  encodeTlv,
  encodeUnbindResp,
  extractFramesFromBuffer,
  isRetryableSmppStatus,
  readCString,
  SmppCommandId,
  SmppCommandStatus,
  SmppDeliverSm,
  SmppRawPdu,
  SmppTlvTag,
} from "../../FeatureSet/Notification/Providers/Smpp/SmppPdu";
import SmppSmsProvider from "../../FeatureSet/Notification/Providers/Smpp/SmppSmsProvider";
import MessageLogRow from "./Fixtures/MessageLogRow";

interface RecordedSubmitSm {
  sourceAddrTon: number;
  sourceAddrNpi: number;
  sourceAddr: string;
  destAddrTon: number;
  destAddrNpi: number;
  destAddr: string;
  esmClass: number;
  registeredDelivery: number;
  dataCoding: number;
  shortMessage: Buffer;
}

class MockSmscServer {
  private server: net.Server | tls.Server;
  private sockets: Set<net.Socket> = new Set();
  public port: number = 0;
  public bindCount: number = 0;
  public unbindCount: number = 0;
  public enquireLinkCount: number = 0;
  public enquireLinkRespCount: number = 0;
  public deliverSmRespCount: number = 0;
  public submitted: Array<RecordedSubmitSm> = [];
  public expectedPassword: string = "smpp-secret-pw";
  public throttleNextCount: number = 0;
  private messageCounter: number = 100;

  public constructor(tlsCert?: { keyPem: string; certPem: string }) {
    const onSocket: (socket: net.Socket) => void = (
      socket: net.Socket,
    ): void => {
      this.sockets.add(socket);
      let buf: Buffer = Buffer.alloc(0);

      socket.on("data", (chunk: Buffer) => {
        buf = buf.length === 0 ? chunk : Buffer.concat([buf, chunk]);
        const { frames, remainder } = extractFramesFromBuffer(buf);
        buf = remainder;

        for (const frame of frames) {
          this.handlePdu(socket, frame);
        }
      });

      socket.on("close", () => {
        this.sockets.delete(socket);
      });
    };

    if (tlsCert) {
      this.server = tls.createServer(
        { key: tlsCert.keyPem, cert: tlsCert.certPem },
        onSocket,
      );
    } else {
      this.server = net.createServer(onSocket);
    }
  }

  public async start(): Promise<void> {
    await new Promise<void>((resolve: () => void) => {
      this.server.listen(0, "127.0.0.1", resolve);
    });
    const addr: { port: number } = this.server.address() as { port: number };
    this.port = addr.port;
  }

  public async stop(): Promise<void> {
    for (const s of this.sockets) {
      s.destroy();
    }
    this.sockets.clear();
    await new Promise<void>((resolve: () => void) => {
      this.server.close(() => {
        resolve();
      });
    });
  }

  public reset(): void {
    this.bindCount = 0;
    this.unbindCount = 0;
    this.enquireLinkCount = 0;
    this.enquireLinkRespCount = 0;
    this.deliverSmRespCount = 0;
    this.submitted = [];
    this.throttleNextCount = 0;
  }

  public sendServerEnquireLink(): void {
    const pdu: Buffer = encodeEnquireLink(9001);
    for (const s of this.sockets) {
      if (!s.destroyed) {
        s.write(pdu);
      }
    }
  }

  public pushDeliveryReceipt(
    messageId: string,
    stat: string,
    err: string,
  ): void {
    const dlrText: string = `id:${messageId} sub:001 dlvrd:001 submit date:2612071800 done date:2612071801 stat:${stat} err:${err} text:Alert`;
    const shortMsg: Buffer = Buffer.from(dlrText, "ascii");
    const body: Buffer = Buffer.concat([
      encodeCString(""), // service_type
      Buffer.from([1, 1]), // source TON/NPI
      encodeCString("15551234567"),
      Buffer.from([1, 1]), // dest TON/NPI
      encodeCString("15550001111"),
      Buffer.from([
        SMPP_ESM_CLASS_DELIVERY_RECEIPT, // esm_class (delivery receipt)
        0, // protocol_id
        0, // priority_flag
      ]),
      encodeCString(""), // schedule_delivery_time
      encodeCString(""), // validity_period
      Buffer.from([
        0, // registered_delivery
        0, // replace_if_present
        0, // data_coding
        0, // sm_default_msg_id
        shortMsg.length,
      ]),
      shortMsg,
    ]);

    const pdu: Buffer = encodePdu(SmppCommandId.DeliverSm, 0, 9002, body);
    for (const s of this.sockets) {
      if (!s.destroyed) {
        s.write(pdu);
      }
    }
  }

  private handlePdu(socket: net.Socket, frame: SmppRawPdu): void {
    switch (frame.commandId) {
      case SmppCommandId.BindTransceiver:
      case SmppCommandId.BindTransmitter:
      case SmppCommandId.BindReceiver: {
        this.bindCount++;
        const sysRead: { value: string; nextOffset: number } = readCString(
          frame.body,
          0,
        );
        const passRead: { value: string; nextOffset: number } = readCString(
          frame.body,
          sysRead.nextOffset,
        );
        const respId: number = (frame.commandId | 0x80000000) >>> 0;

        if (passRead.value !== this.expectedPassword) {
          socket.write(
            encodePdu(
              respId,
              SmppCommandStatus.ESME_RINVPASWD,
              frame.sequenceNumber,
            ),
          );
          return;
        }

        socket.write(
          encodePdu(
            respId,
            SmppCommandStatus.ESME_ROK,
            frame.sequenceNumber,
            encodeCString("MOCK-SMSC"),
          ),
        );
        return;
      }

      case SmppCommandId.SubmitSm: {
        if (this.throttleNextCount > 0) {
          this.throttleNextCount--;
          socket.write(
            encodePdu(
              SmppCommandId.SubmitSmResp,
              SmppCommandStatus.ESME_RTHROTTLED,
              frame.sequenceNumber,
            ),
          );
          return;
        }

        const parsed: SmppDeliverSm = decodeDeliverSm(frame.body);
        this.submitted.push({
          sourceAddrTon: parsed.sourceAddrTon,
          sourceAddrNpi: parsed.sourceAddrNpi,
          sourceAddr: parsed.sourceAddr,
          destAddrTon: parsed.destAddrTon,
          destAddrNpi: parsed.destAddrNpi,
          destAddr: parsed.destAddr,
          esmClass: parsed.esmClass,
          registeredDelivery: parsed.registeredDelivery,
          dataCoding: parsed.dataCoding,
          shortMessage: parsed.shortMessage,
        });

        this.messageCounter++;
        const msgId: string = `smsc-msg-${this.messageCounter}`;
        socket.write(
          encodePdu(
            SmppCommandId.SubmitSmResp,
            SmppCommandStatus.ESME_ROK,
            frame.sequenceNumber,
            encodeCString(msgId),
          ),
        );
        return;
      }

      case SmppCommandId.EnquireLink: {
        this.enquireLinkCount++;
        socket.write(encodeEnquireLinkResp(frame.sequenceNumber));
        return;
      }

      case SmppCommandId.EnquireLinkResp: {
        this.enquireLinkRespCount++;
        return;
      }

      case SmppCommandId.DeliverSmResp: {
        this.deliverSmRespCount++;
        return;
      }

      case SmppCommandId.Unbind: {
        this.unbindCount++;
        socket.write(encodeUnbindResp(frame.sequenceNumber));
        return;
      }

      default:
        break;
    }
  }
}

function generateSelfSignedCertForLoopback(): {
  certPem: string;
  keyPem: string;
} {
  const tmpDir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-smpp-tls-"),
  );
  const keyPath: string = path.join(tmpDir, "key.pem");
  const certPath: string = path.join(tmpDir, "cert.pem");

  try {
    execFileSync(
      "openssl",
      [
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-keyout",
        keyPath,
        "-out",
        certPath,
        "-days",
        "1",
        "-nodes",
        "-subj",
        "/CN=127.0.0.1",
        "-addext",
        "subjectAltName=IP:127.0.0.1",
      ],
      { stdio: "pipe" },
    );

    return {
      certPem: fs.readFileSync(certPath, "utf8"),
      keyPem: fs.readFileSync(keyPath, "utf8"),
    };
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

describe("SmppPdu binary framing & codecs", () => {
  test("extracts fragmented and coalesced PDUs and rejects corrupt lengths", () => {
    const pdu1: Buffer = encodeBindPdu({
      commandId: SmppCommandId.BindTransceiver,
      sequenceNumber: 1,
      systemId: "oneuptime",
      password: "secret",
    });
    const pdu2: Buffer = encodeEnquireLink(2);
    const combined: Buffer = Buffer.concat([pdu1, pdu2]);

    // Split right in the middle of pdu1
    const partA: Buffer = combined.subarray(0, 20);
    const partB: Buffer = combined.subarray(20);

    const first: { frames: Array<SmppRawPdu>; remainder: Buffer } =
      extractFramesFromBuffer(partA);
    expect(first.frames).toHaveLength(0);
    expect(first.remainder.length).toBe(20);

    const second: { frames: Array<SmppRawPdu>; remainder: Buffer } =
      extractFramesFromBuffer(Buffer.concat([first.remainder, partB]));
    expect(second.frames).toHaveLength(2);
    expect(second.frames[0]!.commandId).toBe(SmppCommandId.BindTransceiver);
    expect(second.frames[1]!.commandId).toBe(SmppCommandId.EnquireLink);
    expect(second.remainder.length).toBe(0);

    // Corrupt length < 16 throws
    const bad: Buffer = Buffer.alloc(16);
    bad.writeUInt32BE(4, 0);
    expect(() => {
      extractFramesFromBuffer(bad);
    }).toThrow(BadDataException);
  });

  test("encodes submit_sm with message_payload TLV when payload exceeds 254 bytes and describes status codes", () => {
    const bigPayload: Buffer = Buffer.alloc(300, 0x41);
    const pdu: Buffer = encodeSubmitSmPdu({
      sequenceNumber: 7,
      sourceAddrTon: 1,
      sourceAddrNpi: 1,
      sourceAddr: "15550001111",
      destAddrTon: 1,
      destAddrNpi: 1,
      destAddr: "15551234567",
      esmClass: 0,
      registeredDelivery: 1,
      dataCoding: 0,
      shortMessage: bigPayload,
    });

    const { frames } = extractFramesFromBuffer(pdu);
    expect(frames).toHaveLength(1);
    const parsed: SmppDeliverSm = decodeDeliverSm(frames[0]!.body);
    expect(parsed.shortMessage.length).toBe(0);
    expect(parsed.tlvs.get(SmppTlvTag.MessagePayload)?.length).toBe(300);

    expect(describeSmppStatus(SmppCommandStatus.ESME_RTHROTTLED)).toContain(
      "ESME_RTHROTTLED",
    );
    expect(isRetryableSmppStatus(SmppCommandStatus.ESME_RTHROTTLED)).toBe(true);
    expect(isRetryableSmppStatus(SmppCommandStatus.ESME_RINVPASWD)).toBe(false);
    expect(encodeDeliverSmResp(42).length).toBe(17);
  });
});

describe("SmppEncoding GSM-7, UCS-2 & UDH multipart segmentation", () => {
  test("encodes GSM-7 default alphabet and extension characters without splitting escape pairs", () => {
    expect(canEncodeGsm7("Alert: €100 {ok} [prod]")).toBe(true);
    expect(canEncodeGsm7("Alert 🚀")).toBe(false);

    const extBuf: Buffer = encodeGsm7("€");
    expect(Array.from(extBuf)).toEqual([0x1b, 0x65]);

    // 160 ASCII chars fits in 1 segment with esmClass = 0x00
    const single: SmppEncodedMessage = segmentSmsMessage("A".repeat(160), 0x2a);
    expect(single.encoding).toBe("gsm7");
    expect(single.dataCoding).toBe(SMPP_DATA_CODING_GSM7);
    expect(single.esmClass).toBe(SMPP_ESM_CLASS_DEFAULT);
    expect(single.segments).toHaveLength(1);

    // 152 'A' + '€' (2 septets = 154) + 10 'B' -> '€' MUST NOT be split across part 1 and part 2!
    const boundaryText: string = `${"A".repeat(152)}€${"B".repeat(10)}`;
    const multi: SmppEncodedMessage = segmentSmsMessage(boundaryText, 0x55);
    expect(multi.encoding).toBe("gsm7");
    expect(multi.esmClass).toBe(SMPP_ESM_CLASS_UDHI);
    expect(multi.segments).toHaveLength(2);
    // UDH header check: 05 00 03 55 02 01 and 05 00 03 55 02 02
    expect(Array.from(multi.segments[0]!.subarray(0, 6))).toEqual([
      0x05, 0x00, 0x03, 0x55, 0x02, 0x01,
    ]);
    expect(Array.from(multi.segments[1]!.subarray(0, 6))).toEqual([
      0x05, 0x00, 0x03, 0x55, 0x02, 0x02,
    ]);
    // Part 1 should hold 152 'A' (6 + 152 = 158 bytes), NOT trailing 0x1B
    expect(multi.segments[0]!.length).toBe(6 + 152);
    expect(multi.segments[0]![multi.segments[0]!.length - 1]).not.toBe(0x1b);
    // Part 2 starts immediately with 0x1B 0x65 ('€')
    expect(Array.from(multi.segments[1]!.subarray(6, 8))).toEqual([0x1b, 0x65]);
  });

  test("auto-selects UCS-2 UTF-16BE and never splits UTF-16 surrogate pairs across segments", () => {
    const emojiBuf: Buffer = encodeUcs2("🚨");
    expect(emojiBuf.length).toBe(4);

    // 66 ASCII + '🚨' (2 code units = 68 > 67 multipart limit) + 5 ASCII
    const text: string = `${"X".repeat(66)}🚨${"Y".repeat(5)}`;
    const multi: SmppEncodedMessage = segmentSmsMessage(text, 0x77);
    expect(multi.encoding).toBe("ucs2");
    expect(multi.dataCoding).toBe(SMPP_DATA_CODING_UCS2);
    expect(multi.esmClass).toBe(SMPP_ESM_CLASS_UDHI);
    expect(multi.segments).toHaveLength(2);
    // Part 1 has 6-byte UDH + 66*2 = 132 bytes
    expect(multi.segments[0]!.length).toBe(6 + 132);
    // Part 2 has 6-byte UDH + (2 + 5)*2 = 14 bytes, starting with intact emoji
    expect(multi.segments[1]!.length).toBe(6 + 14);
    expect(multi.segments[1]!.subarray(6, 10)).toEqual(emojiBuf);
  });
});

describe("SmppDlrParser", () => {
  test("parses standard Appendix B receipt text and optional TLVs", () => {
    const dlrText: string =
      "id:MSG-9001 sub:001 dlvrd:001 submit date:2612071800 done date:2612071801 stat:DELIVRD err:000 text:Alert";
    const parsed: ParsedSmppDlr | null = parseSmppDeliveryReceipt({
      serviceType: "",
      sourceAddrTon: 1,
      sourceAddrNpi: 1,
      sourceAddr: "15551234567",
      destAddrTon: 1,
      destAddrNpi: 1,
      destAddr: "15550001111",
      esmClass: SMPP_ESM_CLASS_DELIVERY_RECEIPT,
      protocolId: 0,
      priorityFlag: 0,
      scheduleDeliveryTime: "",
      validityPeriod: "",
      registeredDelivery: 0,
      replaceIfPresentFlag: 0,
      dataCoding: 0,
      smDefaultMsgId: 0,
      shortMessage: Buffer.from(dlrText, "ascii"),
      tlvs: new Map(),
    });

    expect(parsed).not.toBeNull();
    expect(parsed!.messageId).toBe("MSG-9001");
    expect(parsed!.status).toBe(SmsStatus.Delivered);
    expect(parsed!.isFinal).toBe(true);

    // TLV-only DLR (message_state = 5 UNDELIV)
    const tlvMap: Map<number, Buffer> = new Map<number, Buffer>([
      [SmppTlvTag.ReceiptedMessageId, encodeCString("TLV-MSG-44")],
      [SmppTlvTag.MessageState, Buffer.from([5])],
    ]);
    const tlvParsed: ParsedSmppDlr | null = parseSmppDeliveryReceipt({
      serviceType: "",
      sourceAddrTon: 1,
      sourceAddrNpi: 1,
      sourceAddr: "15551234567",
      destAddrTon: 1,
      destAddrNpi: 1,
      destAddr: "15550001111",
      esmClass: SMPP_ESM_CLASS_DELIVERY_RECEIPT,
      protocolId: 0,
      priorityFlag: 0,
      scheduleDeliveryTime: "",
      validityPeriod: "",
      registeredDelivery: 0,
      replaceIfPresentFlag: 0,
      dataCoding: 0,
      smDefaultMsgId: 0,
      shortMessage: Buffer.alloc(0),
      tlvs: tlvMap,
    });

    expect(tlvParsed).not.toBeNull();
    expect(tlvParsed!.messageId).toBe("TLV-MSG-44");
    expect(tlvParsed!.status).toBe(SmsStatus.Undelivered);
    expect(
      encodeTlv({ tag: SmppTlvTag.MessageState, value: Buffer.from([2]) })
        .length,
    ).toBe(5);
  });

  /*
   * A receipt comes in on the SMPP session, with no address made for the
   * message: the session's account names whose SMS it was, so a project's
   * own SMSC's undelivered SMS are the project's, not the installation's.
   */
  test("counts a receipt on the account of the session it came in on", async () => {
    jest.spyOn(SmsLogService, "findOneBy").mockResolvedValue({
      id: ObjectID.generate(),
      status: SmsStatus.Sent,
      createdAt: new Date(Date.now() - 1_000),
    } as unknown as SmsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const receipt: SmppDeliverSm = {
      serviceType: "",
      sourceAddrTon: 1,
      sourceAddrNpi: 1,
      sourceAddr: "15551234567",
      destAddrTon: 1,
      destAddrNpi: 1,
      destAddr: "15550001111",
      esmClass: SMPP_ESM_CLASS_DELIVERY_RECEIPT,
      protocolId: 0,
      priorityFlag: 0,
      scheduleDeliveryTime: "",
      validityPeriod: "",
      registeredDelivery: 0,
      replaceIfPresentFlag: 0,
      dataCoding: 0,
      smDefaultMsgId: 0,
      shortMessage: Buffer.from(
        "id:MSG-9002 sub:001 dlvrd:000 submit date:2612071800 done date:2612071801 stat:UNDELIV err:001 text:Alert",
        "ascii",
      ),
      tlvs: new Map(),
    };

    for (const [session, account] of [
      [undefined, NotificationProviderConfig.Global],
      [{}, NotificationProviderConfig.Global],
      [
        { account: NotificationProviderConfig.Global },
        NotificationProviderConfig.Global,
      ],
      [
        { account: NotificationProviderConfig.Project },
        NotificationProviderConfig.Project,
      ],
    ] as Array<
      [
        { account?: NotificationProviderConfig | undefined } | undefined,
        NotificationProviderConfig,
      ]
    >) {
      expect(await handleSmppDeliveryReceipt(receipt, session)).toBe(true);
      expect(metricsSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          provider: NotificationDeliveryProvider.Smpp,
          providerConfig: account,
          status: NotificationDeliveryStatus.Undelivered,
        }),
      );
    }

    jest.restoreAllMocks();
  });

  /*
   * A receipt's final status is counted for the project its SMS log names,
   * which OneUptime Health > Delivery counts the projects a failure affects
   * by (#13447).
   */
  test("counts a receipt's final status for the project of the log it read", async () => {
    const projectId: ObjectID = ObjectID.generate();

    jest.spyOn(SmsLogService, "findOneBy").mockResolvedValue({
      id: ObjectID.generate(),
      projectId: projectId,
      status: SmsStatus.Sent,
      createdAt: new Date(Date.now() - 1_000),
    } as unknown as SmsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const receipt: SmppDeliverSm = {
      serviceType: "",
      sourceAddrTon: 1,
      sourceAddrNpi: 1,
      sourceAddr: "15551234567",
      destAddrTon: 1,
      destAddrNpi: 1,
      destAddr: "15550001111",
      esmClass: SMPP_ESM_CLASS_DELIVERY_RECEIPT,
      protocolId: 0,
      priorityFlag: 0,
      scheduleDeliveryTime: "",
      validityPeriod: "",
      registeredDelivery: 0,
      replaceIfPresentFlag: 0,
      dataCoding: 0,
      smDefaultMsgId: 0,
      shortMessage: Buffer.from(
        "id:MSG-9003 sub:001 dlvrd:000 submit date:2612071800 done date:2612071801 stat:REJECTD err:002 text:Alert",
        "ascii",
      ),
      tlvs: new Map(),
    };

    expect(
      await handleSmppDeliveryReceipt(receipt, {
        account: NotificationProviderConfig.Project,
      }),
    ).toBe(true);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Smpp,
        projectId: projectId,
      }),
    );

    jest.restoreAllMocks();
  });

  /*
   * A receipt's final status is counted by the receipt whose write moved
   * the log into it (ProviderReportWrite, #13497): the same receipt the
   * SMPP server sends again counts nothing more, and neither does a copy
   * whose write lost to the other.
   */
  test("counts a receipt's final status once: not for a receipt sent again, nor for one whose write lost", async () => {
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const receipt: SmppDeliverSm = {
      serviceType: "",
      sourceAddrTon: 1,
      sourceAddrNpi: 1,
      sourceAddr: "15551234567",
      destAddrTon: 1,
      destAddrNpi: 1,
      destAddr: "15550001111",
      esmClass: SMPP_ESM_CLASS_DELIVERY_RECEIPT,
      protocolId: 0,
      priorityFlag: 0,
      scheduleDeliveryTime: "",
      validityPeriod: "",
      registeredDelivery: 0,
      replaceIfPresentFlag: 0,
      dataCoding: 0,
      smDefaultMsgId: 0,
      shortMessage: Buffer.from(
        "id:MSG-9004 sub:001 dlvrd:001 submit date:2612071800 done date:2612071801 stat:DELIVRD err:000 text:Alert",
        "ascii",
      ),
      tlvs: new Map(),
    };

    const sms: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      providerMessageId: "MSG-9004",
    });
    sms.standIn(SmsLogService);

    expect(await handleSmppDeliveryReceipt(receipt)).toBe(true);
    expect(await handleSmppDeliveryReceipt(receipt)).toBe(true);
    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Smpp,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      providerMessageId: "MSG-9004",
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });

    expect(await handleSmppDeliveryReceipt(receipt)).toBe(true);
    expect(metricsSpy).toHaveBeenCalledTimes(1);

    jest.restoreAllMocks();
  });
});

describe("SmppSmsProvider live TCP & TLS SMSC integration", () => {
  let tcpSmsc: MockSmscServer;
  let tlsSmsc: MockSmscServer;
  let selfSignedCertPem: string;
  let previousAllowlist: string | undefined;

  beforeAll(async () => {
    previousAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "127.0.0.1";

    tcpSmsc = new MockSmscServer();
    await tcpSmsc.start();

    const certPair: { certPem: string; keyPem: string } =
      generateSelfSignedCertForLoopback();
    selfSignedCertPem = certPair.certPem;
    tlsSmsc = new MockSmscServer(certPair);
    await tlsSmsc.start();
  });

  afterAll(async () => {
    await SmppConnectionPool.closeAll();
    await tcpSmsc.stop();
    await tlsSmsc.stop();

    if (previousAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = previousAllowlist;
    }
  });

  beforeEach(() => {
    tcpSmsc.reset();
    tlsSmsc.reset();
  });

  afterEach(async () => {
    jest.restoreAllMocks();
    await SmppConnectionPool.closeAll();
  });

  test("registers Smpp in SmsProviderRegistry", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.Smpp)).toBe(true);
  });

  test("binds transceiver over TCP, reuses pooled session, sends GSM-7 and multipart UCS-2 SMS, and unbinds cleanly", async () => {
    const baseConfig: {
      providerType: CallAndSmsProviderType;
      providerConfig: JSONObject;
      providerSecrets: JSONObject;
    } = {
      providerType: CallAndSmsProviderType.Smpp,
      providerConfig: {
        host: "127.0.0.1",
        port: tcpSmsc.port,
        systemId: "oneuptime",
        sourceAddr: "OneUptime",
        bindMode: "transceiver",
      },
      providerSecrets: {
        password: "smpp-secret-pw",
      },
    };

    const res1: SmsProviderSendResult = await SmppSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "DB primary failover complete",
      config: baseConfig,
      smsLogId: ObjectID.generate(),
      isSensitive: false,
    });

    expect(res1.status).toBe(SmsStatus.Sent);
    expect(res1.providerMessageId).toMatch(/^smsc-msg-\d+$/);
    expect(res1.awaitsCallback).toBe(true);
    expect(tcpSmsc.bindCount).toBe(1);
    expect(tcpSmsc.submitted).toHaveLength(1);
    expect(tcpSmsc.submitted[0]!.sourceAddr).toBe("OneUptime");
    expect(tcpSmsc.submitted[0]!.sourceAddrTon).toBe(5); // Alphanumeric
    expect(tcpSmsc.submitted[0]!.destAddr).toBe("15551234567");
    expect(tcpSmsc.submitted[0]!.destAddrTon).toBe(1); // International
    expect(tcpSmsc.submitted[0]!.registeredDelivery).toBe(1);

    // 2nd send (multipart Unicode) reuses the exact same pooled TCP session (bindCount stays 1!)
    const longUnicode: string = `${"🚨 Critical outage: ".repeat(6)}check dashboard`;
    const res2: SmsProviderSendResult = await SmppSmsProvider.sendSms({
      to: new Phone("+15559998888"),
      message: longUnicode,
      config: baseConfig,
      isSensitive: false,
    });

    expect(res2.status).toBe(SmsStatus.Sent);
    expect(tcpSmsc.bindCount).toBe(1);
    expect(tcpSmsc.submitted.length).toBeGreaterThanOrEqual(3); // 1 single + >=2 multipart segments
    expect(tcpSmsc.submitted[1]!.esmClass).toBe(SMPP_ESM_CLASS_UDHI);
    expect(tcpSmsc.submitted[1]!.dataCoding).toBe(SMPP_DATA_CODING_UCS2);

    // Graceful pool shutdown sends unbind PDU
    expect(SmppConnectionPool.getActiveSessionCount()).toBe(1);
    await SmppConnectionPool.closeAll();
    expect(SmppConnectionPool.getActiveSessionCount()).toBe(0);
    expect(tcpSmsc.unbindCount).toBe(1);
  });

  test("retries transient ESME_RTHROTTLED errors and rejects bad credentials without leaking password", async () => {
    tcpSmsc.throttleNextCount = 1;

    const ok: SmsProviderSendResult = await SmppSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Retry test",
      config: {
        providerType: CallAndSmsProviderType.Smpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tcpSmsc.port,
          systemId: "oneuptime",
          fromNumber: "+15550001111",
        },
        providerSecrets: {
          password: "smpp-secret-pw",
        },
      },
      isSensitive: false,
    });

    expect(ok.status).toBe(SmsStatus.Sent);
    expect(ok.fromNumber?.toString()).toBe("+15550001111");
    expect(tcpSmsc.submitted).toHaveLength(1);

    // Wrong password -> ESME_RINVPASWD
    let authErr: unknown = null;

    try {
      await SmppSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Bad auth",
        config: {
          providerType: CallAndSmsProviderType.Smpp,
          providerConfig: {
            host: "127.0.0.1",
            port: tcpSmsc.port,
            systemId: "oneuptime",
          },
          providerSecrets: {
            password: "wrong-super-secret-password",
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      authErr = err;
    }

    expect(authErr).toBeInstanceOf(BadDataException);
    expect((authErr as Error).message).toContain("ESME_RINVPASWD");
    expect((authErr as Error).message).not.toContain(
      "wrong-super-secret-password",
    );
  });

  test("handles live server enquire_link and inbound deliver_sm DLR updating SmsLog, metrics, and on-call timeline", async () => {
    const smsLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();

    const findOneSpy: SpyInstance<typeof SmsLogService.findOneBy> = jest
      .spyOn(SmsLogService, "findOneBy")
      .mockResolvedValue({
        id: smsLogId,
        status: SmsStatus.Sent,
        userOnCallLogTimelineId: timelineId,
        createdAt: new Date(Date.now() - 1_500),
      } as unknown as SmsLog);

    const casSpy: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);

    const timelineSpy: SpyInstance<
      typeof OnCallNotificationStatus.recordProviderReport
    > = jest
      .spyOn(OnCallNotificationStatus, "recordProviderReport")
      .mockResolvedValue(true);

    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const sendRes: SmsProviderSendResult = await SmppSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "DLR live test",
      config: {
        providerType: CallAndSmsProviderType.Smpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tcpSmsc.port,
          systemId: "oneuptime",
        },
        providerSecrets: {
          password: "smpp-secret-pw",
        },
      },
      smsLogId,
      isSensitive: false,
      // A project's own SMSC: the session's receipts are the project's.
      providerConfig: NotificationProviderConfig.Project,
    });

    // Server sends enquire_link -> client replies with enquire_link_resp
    tcpSmsc.sendServerEnquireLink();

    // Server pushes live deliver_sm receipt over the active transceiver TCP socket
    tcpSmsc.pushDeliveryReceipt(sendRes.providerMessageId!, "DELIVRD", "000");

    // Wait briefly for socket event loop + async DLR handler
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 100);
    });

    expect(tcpSmsc.enquireLinkRespCount).toBe(1);
    expect(tcpSmsc.deliverSmRespCount).toBe(1);
    expect(findOneSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { providerMessageId: sendRes.providerMessageId },
      }),
    );
    expect(casSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: smsLogId,
        data: expect.objectContaining({
          status: SmsStatus.Delivered,
        }),
      }),
    );
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Smpp,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Delivered,
        isOnCallPage: true,
      }),
    );
    expect(timelineSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.Sent,
      }),
    );
  });

  test("enforces custom CA TLS verification against a live TLS SMPP SMSC", async () => {
    // Without custom CA, self-signed TLS SMSC MUST fail
    let tlsError: unknown = null;

    try {
      await SmppSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "TLS fail test",
        config: {
          providerType: CallAndSmsProviderType.Smpp,
          providerConfig: {
            host: "127.0.0.1",
            port: tlsSmsc.port,
            useTls: true,
            systemId: "oneuptime",
          },
          providerSecrets: {
            password: "smpp-secret-pw",
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      tlsError = err;
    }

    expect(tlsError).toBeInstanceOf(BadDataException);
    expect(tlsSmsc.submitted).toHaveLength(0);

    // With customCaPem, TLS bind + submit_sm + client enquire_link succeeds!
    const okRes: SmsProviderSendResult = await SmppSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "TLS encrypted SMS",
      config: {
        providerType: CallAndSmsProviderType.Smpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tlsSmsc.port,
          useTls: true,
          systemId: "oneuptime",
          customCaPem: selfSignedCertPem,
        },
        providerSecrets: {
          password: "smpp-secret-pw",
        },
      },
      isSensitive: false,
    });

    expect(okRes.status).toBe(SmsStatus.Sent);
    expect(tlsSmsc.bindCount).toBe(1);
    expect(tlsSmsc.submitted).toHaveLength(1);

    // Also test explicit client enquire_link over TLS
    const session: SmppSession = await SmppConnectionPool.acquire({
      host: "127.0.0.1",
      port: tlsSmsc.port,
      useTls: true,
      systemId: "oneuptime",
      password: "smpp-secret-pw",
      bindMode: "transceiver",
      customCaPem: selfSignedCertPem,
    });
    await session.sendEnquireLink();
    expect(tlsSmsc.enquireLinkCount).toBe(1);
  });
});

describe("SmppSmsProvider SSRF protection", () => {
  let prevAllow: string | undefined;
  let prevAllowlist: string | undefined;

  beforeEach(() => {
    prevAllow = process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    prevAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
  });

  afterEach(async () => {
    jest.restoreAllMocks();
    await SmppConnectionPool.closeAll();

    if (prevAllow === undefined) {
      delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    } else {
      process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"] = prevAllow;
    }

    if (prevAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = prevAllowlist;
    }
  });

  test.each([
    ["loopback IPv4", "127.0.0.1", 2775],
    ["loopback IPv6", "::1", 2775],
    ["cloud metadata IP", "169.254.169.254", 80],
    ["RFC1918 cluster pod IP", "10.123.4.19", 5432],
    ["GKE internal ClusterIP", "34.118.224.1", 443],
    ["GKE postgres ClusterIP", "34.118.236.65", 4721],
    ["GCP metadata hostname", "metadata.google.internal", 80],
    ["Kubernetes service FQDN", "kubernetes.default.svc", 443],
    [
      "Kubernetes cluster.local",
      "oneuptime-postgresql.default.svc.cluster.local",
      5432,
    ],
  ])(
    "refuses %s (%s:%d) without opening a TCP or TLS socket",
    async (_label: string, host: string, port: number) => {
      const netConnectSpy: SpiedFunction<typeof net.connect> = jest.spyOn(
        net,
        "connect",
      );
      const tlsConnectSpy: SpiedFunction<typeof tls.connect> = jest.spyOn(
        tls,
        "connect",
      );

      await expect(
        SmppConnectionPool.acquire({
          host,
          port,
          useTls: false,
          systemId: "probe",
          password: "secret",
          bindMode: "transceiver",
          responseTimeoutMs: 1000,
        }),
      ).rejects.toThrow(BadDataException);

      expect(netConnectSpy).not.toHaveBeenCalled();
      expect(tlsConnectSpy).not.toHaveBeenCalled();
    },
  );

  test("refuses a hostname that resolves to a private or GKE ClusterIP address without opening a socket", async () => {
    const netConnectSpy: SpiedFunction<typeof net.connect> = jest.spyOn(
      net,
      "connect",
    );
    const lookupSpy: SpiedFunction<typeof dns.promises.lookup> = jest.spyOn(
      dns.promises,
      "lookup",
    );
    lookupSpy.mockResolvedValue([
      { address: "10.123.4.19", family: 4 },
    ] as never);

    await expect(
      SmppConnectionPool.acquire({
        host: "rebind.attacker.example",
        port: 5432,
        useTls: false,
        systemId: "probe",
        password: "secret",
        bindMode: "transceiver",
        responseTimeoutMs: 1000,
      }),
    ).rejects.toThrow(BadDataException);

    expect(netConnectSpy).not.toHaveBeenCalled();
  });

  test("refuses a single-label internal hostname (oneuptime-postgresql) without opening a socket", async () => {
    const netConnectSpy: SpiedFunction<typeof net.connect> = jest.spyOn(
      net,
      "connect",
    );
    const lookupSpy: SpiedFunction<typeof dns.promises.lookup> = jest.spyOn(
      dns.promises,
      "lookup",
    );
    lookupSpy.mockResolvedValue([
      { address: "34.118.236.65", family: 4 },
    ] as never);

    await expect(
      SmppConnectionPool.acquire({
        host: "oneuptime-postgresql",
        port: 5432,
        useTls: false,
        systemId: "probe",
        password: "secret",
        bindMode: "transceiver",
        responseTimeoutMs: 1000,
      }),
    ).rejects.toThrow(BadDataException);

    expect(netConnectSpy).not.toHaveBeenCalled();
  });
});
