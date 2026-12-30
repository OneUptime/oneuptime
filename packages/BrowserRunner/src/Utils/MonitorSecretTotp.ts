import {
  TemplatePlaceholder,
  findTemplatePlaceholders,
  replaceTemplatePlaceholders,
} from "./TemplatePlaceholders";
import {
  MAX_TOTP_SECRETS_PER_STEP,
  MAX_TOTP_SECRET_NAME_LENGTH,
  TotpParameters,
  TotpSecrets,
  readTotpSecrets,
} from "./TotpParameters";
import { generateTotpCode, getTotpWaitInMs } from "./TotpSecret";

export const MONITOR_SECRETS_REFERENCE_PREFIX: string = "monitorSecrets.";
export const TOTP_CODE_FUNCTION_NAME: string = "getTotpCode";

export {
  MAX_TOTP_SECRETS_PER_STEP,
  MAX_TOTP_SECRET_NAME_LENGTH,
  readTotpSecrets,
};
export type { TotpSecrets };

export const TOTP_CODE_MASK_CHARACTER: string = "*";

export function maskTotpCode(code: string): string {
  return TOTP_CODE_MASK_CHARACTER.repeat(code.length);
}

const MAX_WAITS: number = 3;
const DIGITS_ONLY: RegExp = /^\d+$/;
const MAX_REDACTION_DEPTH: number = 256;

function hasOwn(dictionary: Record<string, string>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(dictionary, key);
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return false;
  }

  const prototype: unknown = Object.getPrototypeOf(value);

  return prototype === Object.prototype || prototype === null;
}

export function getReferencedName(
  placeholder: TemplatePlaceholder,
): string | null {
  if (!placeholder.inner.startsWith(MONITOR_SECRETS_REFERENCE_PREFIX)) {
    return null;
  }

  const name: string = placeholder.inner.slice(
    MONITOR_SECRETS_REFERENCE_PREFIX.length,
  );

  return name ? name : null;
}

export function getReferencedSecretNames(text: string): Array<string> {
  const names: Array<string> = [];

  for (const placeholder of findTemplatePlaceholders(text)) {
    const name: string | null = getReferencedName(placeholder);

    if (name && !names.includes(name)) {
      names.push(name);
    }
  }

  return names;
}

export function fillTotpCodes(
  text: string,
  codes: Record<string, string>,
): string {
  if (typeof text !== "string" || text.indexOf("{{") === -1) {
    return text;
  }

  return replaceTemplatePlaceholders(
    text,
    (placeholder: TemplatePlaceholder): string => {
      const name: string | null = getReferencedName(placeholder);

      return name !== null && hasOwn(codes, name)
        ? (codes[name] as string)
        : placeholder.text;
    },
  );
}

export function redactTotpCodes(
  text: string,
  codes: ReadonlyArray<string>,
): string {
  if (typeof text !== "string" || !text || codes.length === 0) {
    return text;
  }

  let redacted: string = text;

  for (const code of codes) {
    if (!DIGITS_ONLY.test(code) || redacted.indexOf(code) === -1) {
      continue;
    }

    redacted = redacted.replace(
      new RegExp(`(^|\\D)${code}(?=\\D|$)`, "g"),
      (_whole: string, before: string): string => {
        return `${before}${maskTotpCode(code)}`;
      },
    );
  }

  return redacted;
}

export function redactTotpCodesInValue<T>(
  value: T,
  codes: ReadonlyArray<string>,
): T {
  if (codes.length === 0) {
    return value;
  }

  const redact: (item: unknown, depth: number) => unknown = (
    item: unknown,
    depth: number,
  ): unknown => {
    if (typeof item === "string") {
      return redactTotpCodes(item, codes);
    }

    if (typeof item === "number") {
      return codes.includes(String(item)) ? maskTotpCode(String(item)) : item;
    }

    if (depth >= MAX_REDACTION_DEPTH) {
      return item;
    }

    if (Array.isArray(item)) {
      return item.map((entry: unknown): unknown => {
        return redact(entry, depth + 1);
      });
    }

    if (isPlainObject(item)) {
      const copy: Record<string, unknown> = {};

      for (const key of Object.keys(item)) {
        copy[redactTotpCodes(key, codes)] = redact(item[key], depth + 1);
      }

      return copy;
    }

    return item;
  };

  return redact(value, 0) as T;
}

export interface TotpCodeAnswer {
  code?: string | undefined;
  waitInMs?: number | undefined;
  error?: string | undefined;
}

export interface TotpCodeIssuerOptions {
  secrets: TotpSecrets;
  now?: (() => number) | undefined;
  sleep?: ((ms: number) => Promise<void>) | undefined;
}

export default class TotpCodeIssuer {
  private readonly secrets: Map<string, TotpParameters> = new Map();
  private readonly issuedCodes: Set<string> = new Set();
  private readonly now: () => number;
  private readonly sleep: (ms: number) => Promise<void>;
  private waitedInMs: number = 0;

  public constructor(options: TotpCodeIssuerOptions) {
    const secrets: TotpSecrets = readTotpSecrets(options.secrets);

    for (const name of Object.keys(secrets)) {
      this.secrets.set(name, secrets[name] as TotpParameters);
    }

    this.now =
      options.now ||
      ((): number => {
        return Date.now();
      });

    this.sleep =
      options.sleep ||
      ((ms: number): Promise<void> => {
        return new Promise((resolve: () => void): void => {
          setTimeout(resolve, ms);
        });
      });
  }

  public hasSecrets(): boolean {
    return this.secrets.size > 0;
  }

  public getSecretNames(): Array<string> {
    return Array.from(this.secrets.keys());
  }

  public getIssuedCodes(): Array<string> {
    return Array.from(this.issuedCodes);
  }

  public getWaitedInMs(): number {
    return this.waitedInMs;
  }

  public async getCode(name: unknown): Promise<string> {
    const secretName: string = this.readName(name);
    const moment: number = await this.getMoment([secretName]);

    return this.issue(secretName, moment);
  }

  public tryGetCode(name: unknown): TotpCodeAnswer {
    let secretName: string;

    try {
      secretName = this.readName(name);
    } catch (error: unknown) {
      return { error: (error as Error).message };
    }

    const moment: number = this.now();
    const waitInMs: number = getTotpWaitInMs(
      this.secrets.get(secretName) as TotpParameters,
      moment,
    );

    if (waitInMs > 0) {
      this.waitedInMs += waitInMs;
      return { waitInMs };
    }

    return { code: this.issue(secretName, moment) };
  }

  public async fill<T>(value: T): Promise<T> {
    const names: Array<string> = [];

    this.walkStrings(value, (text: string): string => {
      for (const name of getReferencedSecretNames(text)) {
        if (this.secrets.has(name) && !names.includes(name)) {
          names.push(name);
        }
      }

      return text;
    });

    if (names.length === 0) {
      return value;
    }

    const moment: number = await this.getMoment(names);
    const codes: Record<string, string> = {};

    for (const name of names) {
      codes[name] = this.issue(name, moment);
    }

    return this.walkStrings(value, (text: string): string => {
      return fillTotpCodes(text, codes);
    });
  }

  public redact<T>(value: T): T {
    return redactTotpCodesInValue(value, this.getIssuedCodes());
  }

  private readName(name: unknown): string {
    if (typeof name !== "string" || !name.trim()) {
      throw new Error(
        'Give oneuptime.getTotpCode the name of a one-time code secret, such as oneuptime.getTotpCode("LoginCode").',
      );
    }

    if (!this.secrets.has(name)) {
      throw new Error(
        `This monitor has no one-time code secret named "${name.slice(0, MAX_TOTP_SECRET_NAME_LENGTH)}". Check the name, that the secret's type is One-time code (TOTP), and that the secret's access lets this monitor use it.`,
      );
    }

    return name;
  }

  private issue(name: string, moment: number): string {
    const code: string = generateTotpCode(
      this.secrets.get(name) as TotpParameters,
      moment,
    );

    this.issuedCodes.add(code);

    return code;
  }

  private async getMoment(names: Array<string>): Promise<number> {
    let moment: number = this.now();

    for (let attempt: number = 0; attempt < MAX_WAITS; attempt++) {
      let waitInMs: number = 0;

      for (const name of names) {
        waitInMs = Math.max(
          waitInMs,
          getTotpWaitInMs(this.secrets.get(name) as TotpParameters, moment),
        );
      }

      if (waitInMs === 0) {
        break;
      }

      await this.sleep(waitInMs);
      this.waitedInMs += waitInMs;

      moment = Math.max(this.now(), moment + waitInMs);
    }

    return moment;
  }

  private walkStrings<T>(value: T, visit: (text: string) => string): T {
    const walk: (item: unknown, depth: number) => unknown = (
      item: unknown,
      depth: number,
    ): unknown => {
      if (typeof item === "string") {
        return visit(item);
      }

      if (depth >= MAX_REDACTION_DEPTH) {
        return item;
      }

      if (Array.isArray(item)) {
        return item.map((entry: unknown): unknown => {
          return walk(entry, depth + 1);
        });
      }

      if (isPlainObject(item)) {
        const copy: Record<string, unknown> = {};

        for (const key of Object.keys(item)) {
          copy[key] = walk(item[key], depth + 1);
        }

        return copy;
      }

      return item;
    };

    return walk(value, 0) as T;
  }
}
