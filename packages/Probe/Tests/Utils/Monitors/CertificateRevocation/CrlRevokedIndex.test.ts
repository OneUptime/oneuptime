// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

import { describe, expect, test } from "@jest/globals";
import { CertificateInfo } from "../../../../Utils/Monitors/CertificateRevocation/CertificateInfo";
import Crl, {
  RevokedCertificates,
  VerifiedCrl,
} from "../../../../Utils/Monitors/CertificateRevocation/Crl";
import Der, {
  DerElement,
  DerParseError,
  DerTag,
} from "../../../../Utils/Monitors/CertificateRevocation/Der";
import RevocationAnswerUtil, {
  CRL_REASON_REMOVE_FROM_CRL,
  RevocationAnswer,
} from "../../../../Utils/Monitors/CertificateRevocation/RevocationAnswer";
import { Oid } from "../../../../Utils/Monitors/CertificateRevocation/Signature";
import { FastestRun, fastestRun } from "Common/Tests/Helpers/FastestRun";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";

/*
 * The compact form a verified CRL keeps its revoked certificates in
 * (#12306): each serial number once, in order, with when it was revoked and
 * why beside it, the DER let go of once read. It used to keep the whole DER
 * and a Map from each serial, as hex text, to where its entry starts -
 * about 140 bytes an entry of a Let's Encrypt CRL, where this keeps about 34.
 *
 * Every answer is held to the one the Map and the DER gave, for lists built
 * here with every kind of entry a CRL may hold: serials of every length,
 * with and without their sign octet, listed twice, entries with a reason,
 * with an invalidity date, with extensions the probe does not understand,
 * and entries it cannot read.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const NOW: Date = new Date();

const CRITICAL_UNKNOWN_OID: string = "1.3.6.1.4.1.99999.1";
const OTHER_UNKNOWN_OID: string = "1.3.6.1.4.1.99999.2";

// -- DER, written by hand -------------------------------------------------

function oidDer(oid: string): Buffer {
  const parts: Array<number> = oid.split(".").map(Number);
  const octets: Array<number> = [
    (parts[0] as number) * 40 + (parts[1] as number),
  ];

  for (const part of parts.slice(2)) {
    const base128: Array<number> = [];
    let rest: number = part;

    do {
      base128.unshift(rest & 0x7f);
      rest = Math.floor(rest / 128);
    } while (rest > 0);

    for (let index: number = 0; index < base128.length - 1; index++) {
      base128[index] = (base128[index] as number) | 0x80;
    }

    octets.push(...base128);
  }

  return Der.encode(DerTag.ObjectIdentifier, Buffer.from(octets));
}

function integerDer(content: Buffer): Buffer {
  return Der.encode(DerTag.Integer, content);
}

function two(value: number): string {
  return String(value).padStart(2, "0");
}

function utcTimeDer(date: Date): Buffer {
  const text: string = `${two(date.getUTCFullYear() % 100)}${two(date.getUTCMonth() + 1)}${two(date.getUTCDate())}${two(date.getUTCHours())}${two(date.getUTCMinutes())}${two(date.getUTCSeconds())}Z`;
  return Der.encode(DerTag.UtcTime, Buffer.from(text, "latin1"));
}

function generalizedTimeDer(date: Date, fraction: string): Buffer {
  const text: string = `${date.getUTCFullYear()}${two(date.getUTCMonth() + 1)}${two(date.getUTCDate())}${two(date.getUTCHours())}${two(date.getUTCMinutes())}${two(date.getUTCSeconds())}${fraction ? `.${fraction}` : ""}Z`;
  return Der.encode(DerTag.GeneralizedTime, Buffer.from(text, "latin1"));
}

function extensionDer(oid: string, isCritical: boolean, value: Buffer): Buffer {
  return Der.encodeSequence([
    oidDer(oid),
    ...(isCritical ? [Der.encode(DerTag.Boolean, Buffer.from([0xff]))] : []),
    Der.encodeOctetString(value),
  ]);
}

function reasonExtensionDer(reasonCode: number, isCritical: boolean): Buffer {
  return extensionDer(
    Oid.CrlReason,
    isCritical,
    Der.encode(DerTag.Enumerated, Buffer.from([reasonCode])),
  );
}

// -- Lists of revoked certificates, drawn from a seed ---------------------

interface ListedEntry {
  // The serial INTEGER's content octets, as the entry writes them.
  serialContent: Buffer;
  der: Buffer;
}

// A serial number's content octets, of the lengths and forms CAs write.
function drawSerialContent(random: SeededRandom): Buffer {
  const length: number = 1 + random(20);
  const octets: Buffer = Buffer.alloc(length);

  for (let index: number = 0; index < length; index++) {
    octets[index] = random(256);
  }

  const form: number = random(10);

  if (form === 0) {
    // A sign octet DER needs: the high bit is set.
    octets[0] = (octets[0] as number) | 0x80;
    return Buffer.concat([Buffer.from([0x00]), octets]);
  }

  if (form === 1) {
    // Redundant leading zeros, which readInteger drops.
    return Buffer.concat([Buffer.from([0x00, 0x00]), octets]);
  }

  if (form === 2) {
    // A negative number, with redundant leading ones.
    octets[0] = (octets[0] as number) | 0x80;
    return Buffer.concat([Buffer.from([0xff]), octets]);
  }

  return octets;
}

function drawRevocationDate(random: SeededRandom): Date {
  return new Date(
    Math.floor(
      (NOW.getTime() - random(400) * DAY_IN_MS - random(86400) * 1000) / 1000,
    ) * 1000,
  );
}

function drawEntry(random: SeededRandom, serialContent: Buffer): ListedEntry {
  const date: Date = drawRevocationDate(random);
  const kind: number = random(20);
  const parts: Array<Buffer> = [integerDer(serialContent)];

  if (kind === 0) {
    // No revocation date at all.
  } else if (kind === 1) {
    // A date that is not one.
    parts.push(Der.encode(DerTag.UtcTime, Buffer.from("not a time", "latin1")));
  } else if (kind === 2) {
    parts.push(generalizedTimeDer(date, String(random(1000)).padStart(3, "0")));
  } else {
    parts.push(utcTimeDer(date));
  }

  const extensions: Array<Buffer> = [];

  if (kind === 3) {
    extensions.push(reasonExtensionDer(random(11), false));
  } else if (kind === 4) {
    extensions.push(reasonExtensionDer(1, true));
  } else if (kind === 5) {
    extensions.push(
      extensionDer(Oid.InvalidityDate, false, generalizedTimeDer(date, "")),
    );
    extensions.push(reasonExtensionDer(random(11), false));
  } else if (kind === 6) {
    // A critical extension the probe does not understand, then a reason.
    extensions.push(
      extensionDer(CRITICAL_UNKNOWN_OID, true, Buffer.from([0x05, 0x00])),
    );
    extensions.push(reasonExtensionDer(1, false));
  } else if (kind === 7) {
    // A reason, then a critical extension the probe does not understand.
    extensions.push(reasonExtensionDer(4, false));
    extensions.push(
      extensionDer(CRITICAL_UNKNOWN_OID, true, Buffer.from([0x05, 0x00])),
    );
  } else if (kind === 8) {
    extensions.push(
      extensionDer(OTHER_UNKNOWN_OID, false, Buffer.from([0x05, 0x00])),
    );
  } else if (kind === 9) {
    // A reason that is not an ENUMERATED.
    extensions.push(
      extensionDer(
        Oid.CrlReason,
        false,
        Der.encode(DerTag.Integer, Buffer.from([1])),
      ),
    );
  } else if (kind === 10) {
    extensions.push(reasonExtensionDer(CRL_REASON_REMOVE_FROM_CRL, false));
  }

  if (extensions.length > 0) {
    parts.push(Der.encodeSequence(extensions));
  }

  return { serialContent: serialContent, der: Der.encodeSequence(parts) };
}

function drawList(seed: number, count: number): Array<ListedEntry> {
  const random: SeededRandom = seededRandom(seed);
  const entries: Array<ListedEntry> = [];

  for (let index: number = 0; index < count; index++) {
    const listedBefore: ListedEntry | undefined =
      entries.length > 0 && random(12) === 0
        ? entries[random(entries.length)]
        : undefined;

    // Now and then a serial listed again, with an entry of its own.
    entries.push(
      drawEntry(
        random,
        listedBefore ? listedBefore.serialContent : drawSerialContent(random),
      ),
    );
  }

  return entries;
}

// The revokedCertificates SEQUENCE OF of a CRL listing these entries.
function listElement(entries: Array<ListedEntry>): DerElement {
  return Der.parse(
    Der.encodeSequence(
      entries.map((entry: ListedEntry): Buffer => {
        return entry.der;
      }),
    ),
  );
}

// -- What the Map and the DER answered ------------------------------------

/*
 * The CRL as it was kept: the DER, and a Map from each serial, as hex, to
 * where its first entry starts. Here in the test only, as the reference.
 */
function answerAsBefore(
  list: DerElement,
  serialNumber: Buffer,
  nextUpdate: Date,
): RevocationAnswer {
  const entries: Map<string, number> = new Map<string, number>();

  Der.forEachChild(list, (entry: DerElement) => {
    const key: string = Der.readInteger(
      Der.readElement(entry.buffer, entry.valueStart, entry.end),
    )
      .toString("hex")
      .toUpperCase();

    if (!entries.has(key)) {
      entries.set(key, entry.start);
    }
  });

  const entryStart: number | undefined = entries.get(
    serialNumber.toString("hex").toUpperCase(),
  );

  if (entryStart === undefined) {
    return { isAnswer: true, isRevoked: false, nextUpdate: nextUpdate };
  }

  try {
    const entryParts: Array<DerElement> = Der.children(
      Der.readElement(list.buffer, entryStart),
    );

    if (!entryParts[1]) {
      // Read as a TypeError before; now a CRL entry that cannot be read.
      throw new DerParseError("CRL entry revocation date is missing.");
    }

    const revokedAt: Date = Der.readTime(entryParts[1]);
    let reasonCode: number | undefined = undefined;

    if (entryParts[2]) {
      for (const extension of Der.children(
        Der.expectTag(entryParts[2], DerTag.Sequence, "CRL entry extensions"),
      )) {
        const parts: Array<DerElement> = Der.children(extension);
        const oid: string = Der.readObjectIdentifier(parts[0] as DerElement);
        const isCritical: boolean =
          parts.length === 3 && Der.readBoolean(parts[1] as DerElement);

        if (oid === Oid.CrlReason) {
          reasonCode = Der.readSmallNumber(
            Der.parse(Der.value(parts[parts.length - 1] as DerElement)),
            DerTag.Enumerated,
          );
        } else if (
          isCritical &&
          oid !== Oid.CrlReason &&
          oid !== Oid.InvalidityDate
        ) {
          return RevocationAnswerUtil.noAnswer(
            `lists the certificate with a critical extension the probe does not understand (${oid})`,
          );
        }
      }
    }

    if (reasonCode === CRL_REASON_REMOVE_FROM_CRL) {
      return { isAnswer: true, isRevoked: false, nextUpdate: nextUpdate };
    }

    return {
      isAnswer: true,
      isRevoked: true,
      revokedAt: revokedAt,
      reason: RevocationAnswerUtil.reasonName(reasonCode),
      nextUpdate: nextUpdate,
    };
  } catch (error) {
    if (error instanceof DerParseError) {
      return RevocationAnswerUtil.noAnswer(
        `could not be read (${error.message})`,
      );
    }

    throw error;
  }
}

function verifiedCrlOf(list: DerElement): VerifiedCrl {
  return {
    thisUpdate: new Date(NOW.getTime() - DAY_IN_MS),
    nextUpdate: new Date(NOW.getTime() + DAY_IN_MS),
    revoked: Crl.indexRevokedCertificates(list),
  };
}

function answerNow(crl: VerifiedCrl, serialNumber: Buffer): RevocationAnswer {
  return Crl.lookup({
    crl: crl,
    certificate: { serialNumber: serialNumber } as CertificateInfo,
    now: NOW,
  });
}

function canonical(serialContent: Buffer): Buffer {
  return Der.readInteger(Der.parse(integerDer(serialContent)));
}

// An answer as text, its fields in one order, to compare and to show.
function written(answer: RevocationAnswer): string {
  if (!answer.isAnswer) {
    return JSON.stringify({ isAnswer: false, problem: answer.problem });
  }

  return JSON.stringify({
    isAnswer: true,
    isRevoked: answer.isRevoked,
    revokedAt: answer.isRevoked ? answer.revokedAt?.toISOString() : undefined,
    reason: answer.isRevoked ? answer.reason : undefined,
    nextUpdate: answer.nextUpdate?.toISOString(),
  });
}

describe("a CRL's revoked certificates, kept compact", () => {
  test.each([
    { seed: 12306, count: 2000 },
    { seed: 12307, count: 300 },
    { seed: 12308, count: 40 },
  ])(
    "answer every listed and unlisted serial as the Map and the DER did (seed $seed, $count entries)",
    (scenario: { seed: number; count: number }) => {
      const entries: Array<ListedEntry> = drawList(
        scenario.seed,
        scenario.count,
      );
      const list: DerElement = listElement(entries);
      const crl: VerifiedCrl = verifiedCrlOf(list);
      const random: SeededRandom = seededRandom(scenario.seed + 1000);
      const asked: Array<Buffer> = entries.map((entry: ListedEntry): Buffer => {
        return canonical(entry.serialContent);
      });

      for (let index: number = 0; index < scenario.count; index++) {
        asked.push(canonical(drawSerialContent(random)));
      }

      const mismatches: Array<string> = [];
      const answers: Map<string, number> = new Map<string, number>();

      for (const serialNumber of asked) {
        const answer: RevocationAnswer = answerNow(crl, serialNumber);
        const expected: RevocationAnswer = answerAsBefore(
          list,
          serialNumber,
          crl.nextUpdate as Date,
        );

        if (written(answer) !== written(expected)) {
          mismatches.push(
            `${serialNumber.toString("hex")}: ${written(answer)}, before ${written(expected)}`,
          );
        }

        const kind: string = !answer.isAnswer
          ? "no answer"
          : answer.isRevoked
            ? "revoked"
            : "not revoked";
        answers.set(kind, (answers.get(kind) || 0) + 1);
      }

      expect(mismatches.slice(0, 5)).toEqual([]);
      // Every kind of answer was compared.
      expect(answers.get("revoked") || 0).toBeGreaterThan(0);
      expect(answers.get("not revoked") || 0).toBeGreaterThan(0);
      expect(answers.get("no answer") || 0).toBeGreaterThan(0);
    },
  );

  test("each serial is kept once, in order, and none of the DER is held", () => {
    const entries: Array<ListedEntry> = drawList(4242, 1500);
    const list: DerElement = listElement(entries);
    const crl: VerifiedCrl = verifiedCrlOf(list);
    const revoked: RevokedCertificates = crl.revoked;
    const distinct: Set<string> = new Set<string>(
      entries.map((entry: ListedEntry): string => {
        return canonical(entry.serialContent).toString("hex");
      }),
    );

    expect(Crl.countEntries(crl)).toBe(distinct.size);
    expect(revoked.revokedAt.length).toBe(distinct.size);
    expect(revoked.reasonCodes.length).toBe(distinct.size);

    let previous: Buffer | undefined = undefined;

    for (let index: number = 0; index < revoked.serialEnds.length; index++) {
      const start: number =
        index === 0 ? 0 : (revoked.serialEnds[index - 1] as number);
      const serial: Buffer = revoked.serials.subarray(
        start,
        revoked.serialEnds[index] as number,
      );

      if (previous) {
        const order: number =
          previous.length - serial.length || Buffer.compare(previous, serial);
        expect(order).toBeLessThan(0);
      }

      previous = serial;
    }

    // The serials are a copy of their own, not a window on the CRL's DER.
    expect(revoked.serials.buffer).not.toBe(list.buffer.buffer);
    expect(revoked.serials.buffer.byteLength).toBe(revoked.serials.length);
  });

  test("its size is what it holds: the serials' bytes and 16 bytes an entry beside them", () => {
    const entries: Array<ListedEntry> = drawList(777, 1000);
    const crl: VerifiedCrl = verifiedCrlOf(listElement(entries));
    const revoked: RevokedCertificates = crl.revoked;
    const columns: number =
      revoked.serials.length +
      revoked.serialEnds.byteLength +
      revoked.revokedAt.byteLength +
      revoked.reasonCodes.byteLength;

    expect(
      revoked.serialEnds.byteLength +
        revoked.revokedAt.byteLength +
        revoked.reasonCodes.byteLength,
    ).toBe(16 * Crl.countEntries(crl));
    expect(Crl.retainedBytes(crl)).toBeGreaterThanOrEqual(columns);
    // What it adds for the rest - the dates, the problems - is small.
    expect(revoked.problems.size).toBeGreaterThan(0);
    expect(Crl.retainedBytes(crl) - columns).toBeLessThan(
      2048 + 400 * revoked.problems.size,
    );
  });

  test("a CRL that lists nothing keeps nothing, and lists no one as revoked", () => {
    const crl: VerifiedCrl = {
      thisUpdate: new Date(NOW.getTime() - DAY_IN_MS),
      nextUpdate: new Date(NOW.getTime() + DAY_IN_MS),
      revoked: Crl.indexRevokedCertificates(undefined),
    };

    expect(Crl.countEntries(crl)).toBe(0);
    expect(answerNow(crl, Buffer.from([0x01]))).toEqual({
      isAnswer: true,
      isRevoked: false,
      nextUpdate: crl.nextUpdate,
    });
  });

  test("a serial listed twice answers with its first entry", () => {
    const serial: Buffer = Buffer.from("0a1b2c3d", "hex");
    const first: Date = new Date(Date.UTC(2026, 0, 2, 3, 4, 5));
    const second: Date = new Date(Date.UTC(2026, 5, 6, 7, 8, 9));
    const list: DerElement = listElement([
      {
        serialContent: serial,
        der: Der.encodeSequence([
          integerDer(serial),
          utcTimeDer(first),
          Der.encodeSequence([reasonExtensionDer(1, false)]),
        ]),
      },
      {
        serialContent: serial,
        der: Der.encodeSequence([
          integerDer(Buffer.concat([Buffer.from([0x00, 0x00]), serial])),
          utcTimeDer(second),
          Der.encodeSequence([reasonExtensionDer(4, false)]),
        ]),
      },
    ]);
    const crl: VerifiedCrl = verifiedCrlOf(list);

    expect(Crl.countEntries(crl)).toBe(1);
    expect(answerNow(crl, serial)).toEqual({
      isAnswer: true,
      isRevoked: true,
      revokedAt: first,
      reason: "Key Compromise",
      nextUpdate: crl.nextUpdate,
    });
  });

  test("a Let's Encrypt-sized list is read in well under a second, and looked up in microseconds", () => {
    // 7,527 entries: a Let's Encrypt shard's, 3 December 2026.
    const random: SeededRandom = seededRandom(7527);
    const entries: Array<ListedEntry> = [];

    for (let index: number = 0; index < 7527; index++) {
      const serial: Buffer = Buffer.alloc(18);

      for (let octet: number = 0; octet < serial.length; octet++) {
        serial[octet] = random(256);
      }

      serial[0] = 0x05 + random(2);
      entries.push({
        serialContent: serial,
        der: Der.encodeSequence([
          integerDer(serial),
          utcTimeDer(drawRevocationDate(random)),
        ]),
      });
    }

    const list: DerElement = listElement(entries);
    // Each attempt reads the list again, into a CRL of its own.
    const read: FastestRun<VerifiedCrl> = fastestRun({
      run: (): VerifiedCrl => {
        return verifiedCrlOf(list);
      },
      limitInMs: 1000,
    });
    const crl: VerifiedCrl = read.result;

    expect(Crl.countEntries(crl)).toBe(7527);
    // 18 bytes of serial and 16 beside it: 34 bytes an entry.
    expect(Crl.retainedBytes(crl)).toBeLessThan(7527 * 34 + 2048);
    expect(read.inMs).toBeLessThan(1000);

    // 20,000 lookups within 4 seconds: 200 microseconds each at most.
    const lookups: number = 20000;
    const looked: FastestRun<number> = fastestRun({
      run: (): number => {
        let revoked: number = 0;

        for (let index: number = 0; index < lookups; index++) {
          const answer: RevocationAnswer = answerNow(
            crl,
            (entries[index % entries.length] as ListedEntry).serialContent,
          );

          revoked += answer.isAnswer && answer.isRevoked ? 1 : 0;
        }

        return revoked;
      },
      limitInMs: 4000,
    });

    // Every entry listed is found, revoked.
    expect(looked.result).toBe(lookups);
    expect(looked.inMs).toBeLessThan(4000);
  });
});
