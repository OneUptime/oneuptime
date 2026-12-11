import { normalizeOtherContactEmails } from "../../../Server/Services/EnterpriseLicenseService";
import BadDataException from "../../../Types/Exception/BadDataException";
import { isErrorSentence } from "../../../Types/Exception/ErrorMessageRule";
import Email from "../../../Types/Email";
import EnterpriseLicenseContacts, {
  MAX_OTHER_LICENSE_CONTACTS,
} from "../../../Utils/EnterpriseLicense/EnterpriseLicenseContacts";
import { describe, expect, test } from "@jest/globals";

/*
 * WHO AT A CUSTOMER HEARS ABOUT THEIR ENTERPRISE LICENSE (#13779).
 *
 * A license's contacts are sent its email, renewal and reminders, each with
 * a link to its page, and only a contact can ask for a new link. So the
 * list is read one way everywhere (EnterpriseLicenseContacts), and stored
 * one way (normalizeOtherContactEmails, on every create and update of a
 * license): an address that is not one is refused, never kept to be
 * matched later.
 */

const thrownBy: (work: () => unknown) => Error | null = (
  work: () => unknown,
): Error | null => {
  try {
    work();
    return null;
  } catch (error) {
    return error as Error;
  }
};

describe("a list of contacts, as a person types it", () => {
  test("is read with commas, semicolons, spaces or one per line between addresses", () => {
    expect(
      EnterpriseLicenseContacts.parse(
        "it@acme.com, ops@acme.com;finance@acme.com\nlegal@acme.com  cto@acme.com",
      ),
    ).toEqual({
      emails: [
        "it@acme.com",
        "ops@acme.com",
        "finance@acme.com",
        "legal@acme.com",
        "cto@acme.com",
      ],
      invalid: [],
    });
  });

  test("keeps each address once, in lower case, in the order written", () => {
    expect(
      EnterpriseLicenseContacts.parse("Ops@Acme.com, it@acme.com, OPS@acme.com")
        .emails,
    ).toEqual(["ops@acme.com", "it@acme.com"]);
  });

  test("names what is not an address, as it was written", () => {
    expect(
      EnterpriseLicenseContacts.parse("it@acme.com, Acme IT, ops@"),
    ).toEqual({
      emails: ["it@acme.com"],
      invalid: ["Acme", "IT", "ops@"],
    });
  });

  test("is empty for nothing at all", () => {
    for (const text of [undefined, null, "", " ,; \n"]) {
      expect(EnterpriseLicenseContacts.parse(text)).toEqual({
        emails: [],
        invalid: [],
      });
    }
  });
});

describe("a license's contacts", () => {
  test("are its email first, then the others, each once", () => {
    expect(
      EnterpriseLicenseContacts.getContacts({
        email: new Email("Buyer@Acme.com"),
        otherContactEmails: "it@acme.com, buyer@acme.com, ops@acme.com",
      }),
    ).toEqual(["buyer@acme.com", "it@acme.com", "ops@acme.com"]);
  });

  test("leave out an email that is not an address, and a license with none has none", () => {
    expect(
      EnterpriseLicenseContacts.getContacts({
        email: "not an address",
        otherContactEmails: "it@acme.com",
      }),
    ).toEqual(["it@acme.com"]);
    expect(EnterpriseLicenseContacts.getContacts({})).toEqual([]);
  });

  test("an address is a contact whatever its case or the spaces around it, and no other is", () => {
    const license: { email: string; otherContactEmails: string } = {
      email: "buyer@acme.com",
      otherContactEmails: "it@acme.com",
    };

    expect(EnterpriseLicenseContacts.isContact(license, " IT@acme.com ")).toBe(
      true,
    );
    expect(EnterpriseLicenseContacts.isContact(license, "buyer@acme.com")).toBe(
      true,
    );
    expect(
      EnterpriseLicenseContacts.isContact(license, "it@acme.com.evil.test"),
    ).toBe(false);
    expect(EnterpriseLicenseContacts.isContact(license, "acme.com")).toBe(
      false,
    );
    expect(EnterpriseLicenseContacts.isContact(license, "")).toBe(false);
  });
});

describe("other contacts, as a license stores them", () => {
  test("are each address once, in lower case, separated by commas", () => {
    expect(
      normalizeOtherContactEmails("IT@acme.com;ops@acme.com\nit@acme.com"),
    ).toBe("it@acme.com, ops@acme.com");
  });

  test("are nothing when none is given", () => {
    for (const value of [undefined, null, "", "  ", ", ;"]) {
      expect(normalizeOtherContactEmails(value)).toBeNull();
    }
  });

  test("refuse what is not an address, naming it, in a sentence", () => {
    const error: Error | null = thrownBy(() => {
      return normalizeOtherContactEmails("it@acme.com, Acme IT");
    });

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toBe(
      "Other contacts must be email addresses, separated by commas. These are not email addresses: Acme, IT.",
    );
    expect(isErrorSentence(error?.message)).toBe(true);
  });

  test("refuse anything but text", () => {
    for (const value of [42, ["it@acme.com"], { email: "it@acme.com" }]) {
      const error: Error | null = thrownBy(() => {
        return normalizeOtherContactEmails(value);
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(isErrorSentence(error?.message)).toBe(true);
    }
  });

  test(`keep up to ${MAX_OTHER_LICENSE_CONTACTS}, and refuse more`, () => {
    const addresses: Array<string> = Array.from(
      { length: MAX_OTHER_LICENSE_CONTACTS + 1 },
      (_: unknown, index: number): string => {
        return `contact${index}@acme.com`;
      },
    );

    expect(
      normalizeOtherContactEmails(
        addresses.slice(0, MAX_OTHER_LICENSE_CONTACTS).join(", "),
      ),
    ).toBe(addresses.slice(0, MAX_OTHER_LICENSE_CONTACTS).join(", "));

    const error: Error | null = thrownBy(() => {
      return normalizeOtherContactEmails(addresses.join(", "));
    });

    expect(error).toBeInstanceOf(BadDataException);
    expect(error?.message).toBe(
      `A license can have up to ${MAX_OTHER_LICENSE_CONTACTS} other contacts.`,
    );
  });
});
