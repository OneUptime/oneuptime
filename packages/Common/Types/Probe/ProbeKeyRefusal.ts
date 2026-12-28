import { JSONObject } from "../JSON";

/*
 * THE LAST TIME A CUSTOM PROBE WAS REFUSED FOR A WRONG KEY, ON ITS PAGE
 * (#12958).
 *
 * The commonest reason a custom probe never connects, or stops after
 * someone clicks Reset Probe Key, is a key that does not match. OneUptime
 * answered it and forgot it: the probe's page said Disconnected, and the
 * reason was in the probe's own log, on a host the person reading the page
 * often cannot reach. Now a request that names a probe that exists with a
 * key that is not its key is written down for 24 hours
 * (Server/Utils/Probe/ProbeKeyRefusals): when, from which address, what
 * release the probe said it runs, and whether the key it sent is the one
 * the probe had before its key was last reset. The probe's page reads it
 * (GET /probe/:id/key-refusal, ProbeAPI), for its own project's members.
 *
 * An id that never belonged to a probe is written down nowhere.
 */

export const PROBE_KEY_REFUSAL_ROUTE: string = "/key-refusal";

// How long a refusal is kept: it says why a probe is Disconnected today.
export const PROBE_KEY_REFUSAL_TTL_SECONDS: number = 24 * 60 * 60;

/*
 * How long a probe's previous key is remembered after Reset Probe Key, to
 * tell a probe still running with it from a key that was mistyped.
 */
export const PROBE_KEY_RESET_TTL_SECONDS: number = 7 * 24 * 60 * 60;

export const MAX_PROBE_KEY_REFUSAL_ADDRESS_LENGTH: number = 64;
export const MAX_PROBE_KEY_REFUSAL_VERSION_LENGTH: number = 100;

export enum ProbeKeyRefusalReason {
  // A key that is not the probe's.
  WrongKey = "wrongKey",
  // The key the probe had before its key was last reset.
  KeyReset = "keyReset",
}

export interface ProbeKeyRefusal {
  // When it was refused (ISO 8601).
  refusedAt: string;
  reason: ProbeKeyRefusalReason;
  // The address the request came from, as OneUptime read it.
  clientAddress: string | null;
  // The release the probe said it runs, when it said.
  sentVersion: string | null;
  // When the probe's key was last reset, for a KeyReset refusal (ISO 8601).
  keyResetAt: string | null;
}

const readIso: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isFinite(time) ? new Date(time).toISOString() : null;
};

/*
 * Text a client sent, kept to what reads as a word on the page: printable,
 * on one line, and no longer than it needs to be.
 */
const readBoundedText: (value: unknown, maxLength: number) => string | null = (
  value: unknown,
  maxLength: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  // eslint-disable-next-line no-control-regex
  const text: string = value.replace(/[\u0000-\u001f\u007f]/g, "").trim();

  return text ? text.slice(0, maxLength) : null;
};

export default class ProbeKeyRefusalUtil {
  public static toJSON(refusal: ProbeKeyRefusal): JSONObject {
    return {
      refusedAt: refusal.refusedAt,
      reason: refusal.reason,
      clientAddress: refusal.clientAddress,
      sentVersion: refusal.sentVersion,
      keyResetAt: refusal.keyResetAt,
    };
  }

  // A refusal as stored or answered: null for anything not this shape.
  public static fromJSON(value: unknown): ProbeKeyRefusal | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const json: JSONObject = value as JSONObject;
    const refusedAt: string | null = readIso(json["refusedAt"]);
    const reason: unknown = json["reason"];

    if (
      !refusedAt ||
      !Object.values(ProbeKeyRefusalReason).includes(
        reason as ProbeKeyRefusalReason,
      )
    ) {
      return null;
    }

    return {
      refusedAt: refusedAt,
      reason: reason as ProbeKeyRefusalReason,
      clientAddress: readBoundedText(
        json["clientAddress"],
        MAX_PROBE_KEY_REFUSAL_ADDRESS_LENGTH,
      ),
      sentVersion: readBoundedText(
        json["sentVersion"],
        MAX_PROBE_KEY_REFUSAL_VERSION_LENGTH,
      ),
      keyResetAt:
        reason === ProbeKeyRefusalReason.KeyReset
          ? readIso(json["keyResetAt"])
          : null,
    };
  }

  /*
   * The answer of GET /probe/:id/key-refusal: { refusal: null } when the
   * probe was not refused in the last 24 hours, or OneUptime could not say.
   */
  public static toAnswer(refusal: ProbeKeyRefusal | null): JSONObject {
    return {
      refusal: refusal ? ProbeKeyRefusalUtil.toJSON(refusal) : null,
    };
  }

  public static fromAnswer(value: unknown): ProbeKeyRefusal | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    return ProbeKeyRefusalUtil.fromJSON((value as JSONObject)["refusal"]);
  }
}
