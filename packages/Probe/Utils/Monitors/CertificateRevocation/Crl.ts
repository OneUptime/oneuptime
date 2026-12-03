import { CertificateInfo } from "./CertificateInfo";
import Der, { DerElement, DerParseError, DerTag } from "./Der";
import RevocationAnswerUtil, {
  CRL_REASON_REMOVE_FROM_CRL,
  RevocationAnswer,
} from "./RevocationAnswer";
import Signature, {
  Oid,
  UnsupportedSignatureAlgorithmError,
} from "./Signature";
import { X509Certificate } from "crypto";

/*
 * Certificate revocation lists (RFC 5280 section 5): the issuer's signed list
 * of every certificate it has revoked. Since 2023 a public CA must publish
 * CRLs while OCSP is optional, and Let's Encrypt and Google Trust Services no
 * longer run OCSP at all, so a CRL is often the only place to ask.
 *
 * A CRL is read once, checked (issued by this certificate's issuer, signed
 * with its key, complete, current) and then kept, compact: what it says of
 * each certificate it lists, sorted by serial number, so looking up one
 * certificate is cheap however many monitors share the issuer. The DER is
 * let go of once read (RevokedCertificates).
 */

const CRL_ENTRY_EXTENSIONS_UNDERSTOOD: ReadonlySet<string> = new Set<string>([
  Oid.CrlReason,
  Oid.InvalidityDate,
]);

const CRL_EXTENSIONS_UNDERSTOOD: ReadonlySet<string> = new Set<string>([
  Oid.CrlNumber,
  Oid.AuthorityKeyIdentifier,
  Oid.IssuingDistributionPoint,
  Oid.FreshestCrl,
]);

/*
 * The certificates a CRL lists, and what it says of each, in columns
 * (#12306): each serial number once, sorted by length and then byte by
 * byte, in one buffer, with when it was revoked and why in typed arrays
 * beside it. About 34 bytes an entry of a Let's Encrypt CRL, whose serials
 * are 18 bytes. The CRL used to be kept whole, with a Map from each serial,
 * as hex text, to where its entry starts: about 140 bytes an entry.
 *
 * Each entry is read in full when the CRL is, so an entry the probe cannot
 * use - one it cannot read, or one with a critical extension it does not
 * understand - keeps why instead, and answers only for its own serial, as
 * when entries were read on lookup.
 */
export interface RevokedCertificates {
  // Every serial number's octets (Der.readInteger's shortest form), in order.
  serials: Buffer;
  // Where each serial ends in serials: it starts where the one before ends.
  serialEnds: Uint32Array;
  // When each was revoked, in milliseconds since 1970.
  revokedAt: Float64Array;
  // Its CRLReason code, or NO_REASON_CODE, or UNUSABLE_ENTRY.
  reasonCodes: Int32Array;
  // Why each UNUSABLE_ENTRY cannot be used, by its index.
  problems: Map<number, string>;
}

// An entry that gives no reason.
export const NO_REASON_CODE: number = -1;

// An entry the probe cannot use: its problem says why.
export const UNUSABLE_ENTRY: number = -2;

/*
 * What the memory a kept CRL holds is counted at, beyond its columns: the
 * objects around them, and each problem's entry in its map.
 */
const RETAINED_BYTES_PER_CRL: number = 1024;
const RETAINED_BYTES_PER_PROBLEM: number = 64;

export interface VerifiedCrl {
  thisUpdate: Date;
  nextUpdate?: Date | undefined;
  // Why this CRL cannot say a certificate is NOT revoked, if it cannot.
  incompleteBecause?: string | undefined;
  // The certificates it lists, and what it says of each.
  revoked: RevokedCertificates;
}

// What one entry of a CRL says, read when the CRL is.
type EntryReading =
  | { revokedAt: number; reasonCode: number }
  | { problem: string };

export type CrlVerification =
  | { isVerified: true; crl: VerifiedCrl }
  | { isVerified: false; problem: string };

export default class Crl {
  // Some servers publish the CRL as PEM rather than DER.
  public static toDer(body: Buffer): Buffer {
    const head: string = body.subarray(0, 1024).toString("latin1");

    if (!head.includes("-----BEGIN X509 CRL-----")) {
      return body;
    }

    const text: string = body.toString("latin1");
    const start: number =
      text.indexOf("-----BEGIN X509 CRL-----") +
      "-----BEGIN X509 CRL-----".length;
    const end: number = text.indexOf("-----END X509 CRL-----", start);

    if (end < 0) {
      return body;
    }

    return Buffer.from(text.slice(start, end), "base64");
  }

  /*
   * Reads and checks a CRL fetched for a certificate issued by issuer. It is
   * verified against the issuer's key, so the result can be reused for every
   * other certificate the same issuer signed.
   */
  public static verify(data: {
    der: Buffer;
    certificate: CertificateInfo;
    issuerCertificate: X509Certificate;
  }): CrlVerification {
    try {
      return Crl.read(data);
    } catch (error) {
      if (error instanceof UnsupportedSignatureAlgorithmError) {
        return { isVerified: false, problem: `is ${error.message}` };
      }

      if (error instanceof DerParseError) {
        return {
          isVerified: false,
          problem: `could not be read (${error.message})`,
        };
      }

      throw error;
    }
  }

  // What a verified CRL says about one certificate, now.
  public static lookup(data: {
    crl: VerifiedCrl;
    certificate: CertificateInfo;
    now: Date;
  }): RevocationAnswer {
    const notCurrent: string | null = RevocationAnswerUtil.checkCurrent({
      thisUpdate: data.crl.thisUpdate,
      nextUpdate: data.crl.nextUpdate,
      now: data.now,
    });

    if (notCurrent) {
      return RevocationAnswerUtil.noAnswer(notCurrent);
    }

    if (data.crl.incompleteBecause) {
      return RevocationAnswerUtil.noAnswer(data.crl.incompleteBecause);
    }

    const revoked: RevokedCertificates = data.crl.revoked;
    const index: number = Crl.findRevoked(
      revoked,
      data.certificate.serialNumber,
    );
    const reasonCode: number | undefined = revoked.reasonCodes[index];

    // Not listed; or, from a delta CRL (refused above), un-revoked.
    if (reasonCode === undefined || reasonCode === CRL_REASON_REMOVE_FROM_CRL) {
      return {
        isAnswer: true,
        isRevoked: false,
        nextUpdate: data.crl.nextUpdate,
      };
    }

    if (reasonCode === UNUSABLE_ENTRY) {
      return RevocationAnswerUtil.noAnswer(
        revoked.problems.get(index) || "could not be read",
      );
    }

    return {
      isAnswer: true,
      isRevoked: true,
      revokedAt: new Date(revoked.revokedAt[index] as number),
      reason: RevocationAnswerUtil.reasonName(
        reasonCode === NO_REASON_CODE ? undefined : reasonCode,
      ),
      nextUpdate: data.crl.nextUpdate,
    };
  }

  /*
   * Reads every entry of a CRL's revokedCertificates into its compact
   * form. A serial number that cannot be read fails the whole CRL (a
   * DerParseError), as it always did; anything else wrong with an entry is
   * kept as that entry's problem. A serial listed twice keeps its first
   * entry.
   */
  public static indexRevokedCertificates(
    revokedCertificates: DerElement | undefined,
  ): RevokedCertificates {
    const der: Buffer = revokedCertificates
      ? revokedCertificates.buffer
      : Buffer.alloc(0);

    // Each entry in the order listed: where its serial is in der, and what it says.
    const starts: Array<number> = [];
    const ends: Array<number> = [];
    const revokedAt: Array<number> = [];
    const reasonCodes: Array<number> = [];
    const problems: Map<number, string> = new Map<number, string>();

    if (revokedCertificates) {
      Der.forEachChild(revokedCertificates, (entry: DerElement) => {
        // SEQUENCE { userCertificate INTEGER, revocationDate Time, crlEntryExtensions OPTIONAL }
        const serialNumber: DerElement = Der.readElement(
          entry.buffer,
          entry.valueStart,
          entry.end,
        );
        // Its shortest form, which ends where the INTEGER does.
        const serialLength: number = Der.readInteger(serialNumber).length;
        const reading: EntryReading = Crl.readEntry(entry);

        if ("problem" in reading) {
          problems.set(starts.length, reading.problem);
          revokedAt.push(0);
          reasonCodes.push(UNUSABLE_ENTRY);
        } else {
          revokedAt.push(reading.revokedAt);
          reasonCodes.push(reading.reasonCode);
        }

        starts.push(serialNumber.end - serialLength);
        ends.push(serialNumber.end);
      });
    }

    // Shorter serials first, then byte by byte; a serial listed twice, first entry first.
    const order: Uint32Array = new Uint32Array(starts.length);

    for (let index: number = 0; index < order.length; index++) {
      order[index] = index;
    }

    order.sort((a: number, b: number): number => {
      return (
        (ends[a] as number) -
          (starts[a] as number) -
          ((ends[b] as number) - (starts[b] as number)) ||
        der.compare(
          der,
          starts[b] as number,
          ends[b] as number,
          starts[a] as number,
          ends[a] as number,
        ) ||
        a - b
      );
    });

    const kept: Array<number> = [];
    let serialBytes: number = 0;

    for (const index of order) {
      const previous: number | undefined = kept[kept.length - 1];

      if (
        previous !== undefined &&
        (ends[previous] as number) - (starts[previous] as number) ===
          (ends[index] as number) - (starts[index] as number) &&
        der.compare(
          der,
          starts[index] as number,
          ends[index] as number,
          starts[previous] as number,
          ends[previous] as number,
        ) === 0
      ) {
        continue;
      }

      kept.push(index);
      serialBytes += (ends[index] as number) - (starts[index] as number);
    }

    // Copied out, so nothing holds on to the CRL's DER.
    const revoked: RevokedCertificates = {
      serials: Buffer.alloc(serialBytes),
      serialEnds: new Uint32Array(kept.length),
      revokedAt: new Float64Array(kept.length),
      reasonCodes: new Int32Array(kept.length),
      problems: new Map<number, string>(),
    };
    let offset: number = 0;

    kept.forEach((index: number, position: number) => {
      offset += der.copy(
        revoked.serials,
        offset,
        starts[index] as number,
        ends[index] as number,
      );
      revoked.serialEnds[position] = offset;
      revoked.revokedAt[position] = revokedAt[index] as number;
      revoked.reasonCodes[position] = reasonCodes[index] as number;

      const problem: string | undefined = problems.get(index);

      if (problem !== undefined) {
        revoked.problems.set(position, problem);
      }
    });

    return revoked;
  }

  // Where a serial number is among a CRL's entries, or -1 if it is not listed.
  public static findRevoked(
    revoked: RevokedCertificates,
    serialNumber: Buffer,
  ): number {
    let low: number = 0;
    let high: number = revoked.serialEnds.length - 1;

    while (low <= high) {
      const middle: number = (low + high) >>> 1;
      const start: number =
        middle === 0 ? 0 : (revoked.serialEnds[middle - 1] as number);
      const end: number = revoked.serialEnds[middle] as number;
      // Below 0 when the entry's serial comes before the one looked for.
      const order: number =
        end - start - serialNumber.length ||
        revoked.serials.compare(
          serialNumber,
          0,
          serialNumber.length,
          start,
          end,
        );

      if (order === 0) {
        return middle;
      }

      if (order < 0) {
        low = middle + 1;
      } else {
        high = middle - 1;
      }
    }

    return -1;
  }

  // How many certificates a CRL lists, each serial number counted once.
  public static countEntries(crl: VerifiedCrl): number {
    return crl.revoked.serialEnds.length;
  }

  /*
   * The memory a verified CRL holds, as the CRL cache counts it against
   * PROBE_CRL_CACHE_MAX_MB: its columns, its problems, and a little for the
   * objects around them.
   */
  public static retainedBytes(crl: VerifiedCrl): number {
    const revoked: RevokedCertificates = crl.revoked;
    let problemBytes: number = 0;

    for (const problem of revoked.problems.values()) {
      problemBytes += RETAINED_BYTES_PER_PROBLEM + 2 * problem.length;
    }

    return (
      RETAINED_BYTES_PER_CRL +
      revoked.serials.length +
      revoked.serialEnds.byteLength +
      revoked.revokedAt.byteLength +
      revoked.reasonCodes.byteLength +
      problemBytes
    );
  }

  private static read(data: {
    der: Buffer;
    certificate: CertificateInfo;
    issuerCertificate: X509Certificate;
  }): CrlVerification {
    /*
     * CertificateList ::= SEQUENCE {
     *   tbsCertList TBSCertList,
     *   signatureAlgorithm AlgorithmIdentifier,
     *   signatureValue BIT STRING }
     */
    const certificateList: DerElement = Der.expectTag(
      Der.parse(data.der),
      DerTag.Sequence,
      "CRL",
    );
    const listParts: Array<DerElement> = Der.children(certificateList);
    const tbsCertList: DerElement = Der.expectTag(
      listParts[0],
      DerTag.Sequence,
      "TBSCertList",
    );
    const signatureAlgorithmOid: string = Signature.readAlgorithmOid(
      listParts[1],
    );
    const signature: Buffer = Der.readBitString(
      Der.expectTag(listParts[2], DerTag.BitString, "CRL signature"),
    );

    /*
     * TBSCertList ::= SEQUENCE {
     *   version Version OPTIONAL,
     *   signature AlgorithmIdentifier,
     *   issuer Name,
     *   thisUpdate Time,
     *   nextUpdate Time OPTIONAL,
     *   revokedCertificates SEQUENCE OF SEQUENCE { ... } OPTIONAL,
     *   crlExtensions [0] EXPLICIT Extensions OPTIONAL }
     */
    const fields: Array<DerElement> = Der.children(tbsCertList);
    let index: number = 0;

    if (fields[index] && (fields[index] as DerElement).tag === DerTag.Integer) {
      index++;
    }

    const innerSignatureAlgorithmOid: string = Signature.readAlgorithmOid(
      fields[index++],
    );
    const issuerName: DerElement = Der.expectTag(
      fields[index++],
      DerTag.Sequence,
      "CRL issuer",
    );
    const thisUpdate: Date = Der.readTime(fields[index++] as DerElement);
    let nextUpdate: Date | undefined = undefined;

    if (Der.isTime(fields[index])) {
      nextUpdate = Der.readTime(fields[index++] as DerElement);
    }

    let revokedCertificates: DerElement | undefined = undefined;
    if (
      fields[index] &&
      (fields[index] as DerElement).tag === DerTag.Sequence
    ) {
      revokedCertificates = fields[index++];
    }

    let crlExtensions: DerElement | undefined = undefined;
    if (fields[index] && Der.isContextTag(fields[index] as DerElement, 0)) {
      crlExtensions = Der.children(fields[index++] as DerElement)[0];
    }

    if (!Der.encoded(issuerName).equals(data.certificate.issuerNameDer)) {
      return {
        isVerified: false,
        problem: "was published by another issuer than the certificate's",
      };
    }

    if (signatureAlgorithmOid !== innerSignatureAlgorithmOid) {
      return {
        isVerified: false,
        problem: "names two different signature algorithms",
      };
    }

    const isSignedByIssuer: boolean = Signature.verify({
      signatureAlgorithmOid: signatureAlgorithmOid,
      signedBytes: Der.encoded(tbsCertList),
      signature: signature,
      publicKey: data.issuerCertificate.publicKey,
    });

    if (!isSignedByIssuer) {
      return {
        isVerified: false,
        problem: "is not signed by the certificate's issuer",
      };
    }

    const incompleteBecause: string | undefined = crlExtensions
      ? Crl.readIncompleteness(crlExtensions)
      : undefined;

    return {
      isVerified: true,
      crl: {
        thisUpdate: thisUpdate,
        nextUpdate: nextUpdate,
        incompleteBecause: incompleteBecause,
        revoked: Crl.indexRevokedCertificates(revokedCertificates),
      },
    };
  }

  /*
   * A CRL can only say a certificate is NOT revoked when it is a complete,
   * direct list for end-entity certificates. A delta CRL, one limited to some
   * reasons or to CA certificates, an indirect CRL, or one with a critical
   * extension this code does not understand (RFC 5280 says not to use it)
   * cannot.
   */
  private static readIncompleteness(
    crlExtensions: DerElement,
  ): string | undefined {
    for (const extension of Der.children(
      Der.expectTag(crlExtensions, DerTag.Sequence, "CRL extensions"),
    )) {
      const parts: Array<DerElement> = Der.children(extension);
      const oid: string = Der.readObjectIdentifier(parts[0] as DerElement);
      const isCritical: boolean =
        parts.length === 3 && Der.readBoolean(parts[1] as DerElement);

      if (oid === Oid.DeltaCrlIndicator) {
        return "is a delta CRL";
      }

      if (oid === Oid.IssuingDistributionPoint) {
        /*
         * IssuingDistributionPoint ::= SEQUENCE {
         *   distributionPoint [0], onlyContainsUserCerts [1] BOOLEAN,
         *   onlyContainsCACerts [2] BOOLEAN, onlySomeReasons [3],
         *   indirectCRL [4] BOOLEAN, onlyContainsAttributeCerts [5] BOOLEAN }
         */
        const issuingDistributionPoint: DerElement = Der.expectTag(
          Der.parse(Der.value(parts[parts.length - 1] as DerElement)),
          DerTag.Sequence,
          "Issuing distribution point",
        );

        for (const field of Der.children(issuingDistributionPoint)) {
          const isTrue: boolean =
            !Der.isConstructed(field) && Der.value(field)[0] !== 0x00;

          if (Der.isContextTag(field, 2) && isTrue) {
            return "only lists CA certificates";
          }

          if (Der.isContextTag(field, 3)) {
            return "only lists some revocation reasons";
          }

          if (Der.isContextTag(field, 4) && isTrue) {
            return "is an indirect CRL";
          }

          if (Der.isContextTag(field, 5) && isTrue) {
            return "only lists attribute certificates";
          }
        }

        continue;
      }

      if (isCritical && !CRL_EXTENSIONS_UNDERSTOOD.has(oid)) {
        return `has a critical extension the probe does not understand (${oid})`;
      }
    }

    return undefined;
  }

  /*
   * What one entry says: when the certificate was revoked and why, or why
   * the probe cannot use the entry - read as a lookup of it used to.
   */
  private static readEntry(entry: DerElement): EntryReading {
    try {
      const entryParts: Array<DerElement> = Der.children(entry);
      const revocationDate: DerElement | undefined = entryParts[1];

      if (!revocationDate) {
        throw new DerParseError("CRL entry revocation date is missing.");
      }

      const revokedAt: number = Der.readTime(revocationDate).getTime();
      let reasonCode: number = NO_REASON_CODE;

      const entryExtensions: DerElement | undefined = entryParts[2];

      if (entryExtensions) {
        for (const extension of Der.children(
          Der.expectTag(
            entryExtensions,
            DerTag.Sequence,
            "CRL entry extensions",
          ),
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
          } else if (isCritical && !CRL_ENTRY_EXTENSIONS_UNDERSTOOD.has(oid)) {
            return {
              problem: `lists the certificate with a critical extension the probe does not understand (${oid})`,
            };
          }
        }
      }

      return { revokedAt: revokedAt, reasonCode: reasonCode };
    } catch (error) {
      if (error instanceof DerParseError) {
        return { problem: `could not be read (${error.message})` };
      }

      throw error;
    }
  }
}
