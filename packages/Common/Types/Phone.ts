import ColumnLength from "./Database/ColumnLength";
import DatabaseProperty from "./Database/DatabaseProperty";
import BadDataException from "./Exception/BadDataException";
import { JSONObject, ObjectType } from "./JSON";
import { FindOperator } from "typeorm";
import { refusedValue } from "../Utils/RefusedValue";

export default class Phone extends DatabaseProperty {
  private _phone: string = "";
  public get phone(): string {
    return this._phone;
  }

  public static pickPhoneNumberToSendSMSOrCallFrom(data: {
    to: Phone | string;
    primaryPhoneNumberToPickFrom: Phone | string;
    secondaryPhoneNumbersToPickFrom: Phone[] | string[];
  }): Phone {
    /*
     * convert all to string, so that we can compare them
     * if the country code matches in secondary phone numbers, then pick that number
     * if no country code matches, then pick the primary phone number and return it.
     */

    const to: string =
      typeof data.to === "string" ? data.to : data.to.toString();
    const primaryPhoneNumberToPickFrom: string =
      typeof data.primaryPhoneNumberToPickFrom === "string"
        ? data.primaryPhoneNumberToPickFrom
        : data.primaryPhoneNumberToPickFrom.toString();

    const secondaryPhoneNumbersToPickFrom: string[] =
      data.secondaryPhoneNumbersToPickFrom.map((phone: Phone | string) => {
        return typeof phone === "string" ? phone : phone.toString();
      });

    type NormalizePhoneNumberFunction = (phone: string) => string;

    const normalizePhoneNumber: NormalizePhoneNumberFunction = (
      phone: string,
    ): string => {
      phone = phone.trim();
      return phone.startsWith("+") ? phone.substring(1) : phone;
    };

    const toCountryCode: string = normalizePhoneNumber(to).substring(0, 2);

    const primaryPhoneNumberToPickFromCountryCode: string =
      normalizePhoneNumber(primaryPhoneNumberToPickFrom).substring(0, 2);

    if (toCountryCode === primaryPhoneNumberToPickFromCountryCode) {
      return new Phone(primaryPhoneNumberToPickFrom);
    }

    for (const secondaryPhoneNumber of secondaryPhoneNumbersToPickFrom) {
      const secondaryPhoneNumberCountryCode: string = normalizePhoneNumber(
        secondaryPhoneNumber,
      ).substring(0, 2);
      if (toCountryCode === secondaryPhoneNumberCountryCode) {
        return new Phone(secondaryPhoneNumber);
      }
    }

    return new Phone(primaryPhoneNumberToPickFrom);
  }

  public set phone(v: string) {
    /*
     * TODO: Have a valid regex for phone.
     * const re: RegExp =
     *     /^(([^<>()[\].,;:\s@"]+(.[^<>()[\].,;:\s@"]+)*)|(".+"))@(([^<>()[\].,;:\s@"]+.)+[^<>()[\].,;:\s@"]{2,})$/i;
     * const isValid: boolean = re.test(v);
     * if (!isValid) {
     *     throw new BadDataException('Phone is not in valid format.');
     * }
     */

    v = v.trim();

    const re: RegExp = /^[+]?[(]?[0-9]{3}[)]?[-\s.]?[0-9]{3}[-\s.]?[0-9]{4,7}$/; // regex for international phone numbers format based on (ITU-T E.123)

    if (re.test(v)) {
      this._phone = v;
      return;
    }

    /*
     * People group a number the way it is said: "+1 415 555 1234",
     * "+44 20 7946 0958", "07911 123456". The check above only takes
     * three-three-four, so a number like these is taken as its digits, which
     * is also the form SMS and call providers want. Everything the check above
     * takes stays exactly as typed: a stored number comes through here again
     * each time it is read (fromDatabase).
     */
    const digits: string =
      v.length <= ColumnLength.Phone ? v.replace(/[\s().-]/g, "") : "";
    const digitsRe: RegExp = /^[+]?[0-9]{8,15}$/;

    if (digitsRe.test(digits)) {
      this._phone = digits;
      return;
    }

    throw new BadDataException(
      `Phone is not in valid format: ${refusedValue(v)}`,
    );
  }

  public constructor(phone: string | Phone) {
    super();

    if (phone instanceof Phone) {
      phone = phone.phone;
    }

    this.phone = phone;
  }

  public override toString(): string {
    return this.phone;
  }

  /*
   * Whether two numbers are the same line, however each was typed. A number
   * is stored as it was entered, so "+1 (555) 123-0100" and "+15551230100"
   * are different strings; their digits are not. A number written with its
   * country code and one written without are different digits, and are not
   * matched - the safe way round for everything that asks.
   */
  public static isSameNumber(
    first: Phone | string | undefined | null,
    second: Phone | string | undefined | null,
  ): boolean {
    if (!first || !second) {
      return false;
    }

    const digitsOf: (phone: Phone | string) => string = (
      phone: Phone | string,
    ): string => {
      return phone.toString().replace(/\D/g, "");
    };

    const firstDigits: string = digitsOf(first);

    return firstDigits.length > 0 && firstDigits === digitsOf(second);
  }

  public override toJSON(): JSONObject {
    return {
      _type: ObjectType.Phone,
      value: (this as Phone).toString(),
    };
  }

  public static override fromJSON(json: JSONObject): Phone {
    if (json["_type"] === ObjectType.Phone) {
      return new Phone((json["value"] as string) || "");
    }

    throw new BadDataException("Invalid JSON: " + JSON.stringify(json));
  }

  protected static override toDatabase(
    value: Phone | FindOperator<Phone>,
  ): string | null {
    if (value) {
      if (typeof value === "string") {
        value = new Phone(value);
      }

      return value.toString();
    }

    return null;
  }

  protected static override fromDatabase(_value: string): Phone | null {
    if (_value) {
      return new Phone(_value);
    }

    return null;
  }

  // Map of calling code prefixes to ISO country codes
  private static readonly CALLING_CODE_TO_COUNTRY_MAP: Record<string, string> =
    {
      "+1": "US", // US and Canada
      "+44": "GB", // United Kingdom
      "+61": "AU", // Australia
      "+49": "DE", // Germany
      "+33": "FR", // France
      "+91": "IN", // India
      "+81": "JP", // Japan
      "+86": "CN", // China
      "+55": "BR", // Brazil
      "+52": "MX", // Mexico
    };

  /**
   * Extract ISO country code from a phone number
   * @param phoneNumber - The phone number (e.g., "+15551234567")
   * @returns ISO country code (e.g., "US") or "US" as default
   */
  public static getCountryCodeFromPhoneNumber(phoneNumber: string): string {
    for (const [prefix, countryCode] of Object.entries(
      Phone.CALLING_CODE_TO_COUNTRY_MAP,
    )) {
      if (phoneNumber.startsWith(prefix)) {
        return countryCode;
      }
    }
    return "US"; // Default to US if unknown
  }

  /*
   * E.164's two-digit country calling codes: +1 and +7 are one digit, and
   * every code not listed here is three (+353, +880).
   */
  private static readonly TWO_DIGIT_CALLING_CODES: ReadonlyArray<string> = (
    "20 27 30 31 32 33 34 36 39 40 41 43 44 45 46 47 48 49 51 52 53 54 55 " +
    "56 57 58 60 61 62 63 64 65 66 81 82 84 86 90 91 92 93 94 95 98"
  ).split(" ");

  /*
   * The country calling code a number is written with (#13031): "+1" for
   * "+14155550100", "+44" for "+447700900100", "+353" for an Irish number;
   * null for one not written with its "+" and country code, which does not
   * say. +1 is the North American Numbering Plan as a whole: the US,
   * Canada and much of the Caribbean.
   */
  public static getCallingCode(
    phoneNumber: Phone | string | null | undefined,
  ): string | null {
    const written: string = (phoneNumber || "").toString().trim();

    if (!written.startsWith("+")) {
      return null;
    }

    const digits: string = written.slice(1).replace(/[\s().-]/g, "");
    // E.164: a country code, which never starts with 0, and 15 digits at most.
    const e164Digits: RegExp = /^[1-9]\d{6,14}$/;

    if (!e164Digits.test(digits)) {
      return null;
    }

    if (digits.startsWith("1") || digits.startsWith("7")) {
      return `+${digits.slice(0, 1)}`;
    }

    const twoDigits: string = digits.slice(0, 2);

    return Phone.TWO_DIGIT_CALLING_CODES.includes(twoDigits)
      ? `+${twoDigits}`
      : `+${digits.slice(0, 3)}`;
  }

  /**
   * Extract area code from a phone number
   * Currently only supports US/Canada (+1) numbers
   * @param phoneNumber - The phone number (e.g., "+15551234567")
   * @returns Area code (e.g., "555") or empty string for non-US/CA numbers
   */
  public static getAreaCodeFromPhoneNumber(phoneNumber: string): string {
    // For US/Canada numbers (+1), extract the next 3 digits
    if (phoneNumber.startsWith("+1")) {
      const number: string = phoneNumber.substring(2);
      if (number.length >= 3) {
        return number.substring(0, 3);
      }
    }
    // For other countries, area code extraction is more complex
    return "";
  }
}
