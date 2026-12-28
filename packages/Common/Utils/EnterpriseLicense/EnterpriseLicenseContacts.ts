import Email from "../../Types/Email";

/*
 * THE PEOPLE AT A CUSTOMER WHO HEAR ABOUT THEIR ENTERPRISE LICENSE (#13779).
 *
 * A license names its contacts: its email, and the other addresses
 * OneUptime keeps for it (EnterpriseLicense.otherContactEmails), whoever
 * buys it being seldom whoever installs it. They are sent the license
 * email, its renewal and its reminders, and only they can open the
 * license's page. Read the same way wherever a contact list is written or
 * read: the Admin Dashboard's form, the service that stores it and the
 * license server that sends to it.
 */

// The most other contacts a license keeps, besides its own email.
export const MAX_OTHER_LICENSE_CONTACTS: number = 10;

// Commas, semicolons and any white space between addresses.
const SEPARATORS: RegExp = /[\s,;]+/;

export interface ParsedLicenseContacts {
  // Each valid address once, lower-case, in the order written.
  emails: Array<string>;
  // What was written that is not one email address, as written.
  invalid: Array<string>;
}

export default class EnterpriseLicenseContacts {
  /*
   * The addresses in a list as a person types it: "a@x.com, b@x.com",
   * one per line, or with semicolons between them.
   */
  public static parse(text: string | null | undefined): ParsedLicenseContacts {
    const emails: Array<string> = [];
    const invalid: Array<string> = [];

    if (typeof text !== "string") {
      return { emails, invalid };
    }

    for (const part of text.split(SEPARATORS)) {
      const written: string = part.trim();

      if (!written) {
        continue;
      }

      const email: string = written.toLowerCase();

      if (!Email.isValid(email)) {
        invalid.push(written);
        continue;
      }

      if (!emails.includes(email)) {
        emails.push(email);
      }
    }

    return { emails, invalid };
  }

  // The list as it is stored: the addresses, separated by commas.
  public static format(emails: Array<string>): string {
    return emails.join(", ");
  }

  /*
   * Every contact of a license: its email first, then the others, each
   * once. An address that is not valid is left out.
   */
  public static getContacts(license: {
    email?: Email | string | null | undefined;
    otherContactEmails?: string | null | undefined;
  }): Array<string> {
    const contacts: Array<string> = [];
    const primary: string = license.email
      ? license.email.toString().trim().toLowerCase()
      : "";

    if (primary && Email.isValid(primary)) {
      contacts.push(primary);
    }

    for (const email of EnterpriseLicenseContacts.parse(
      license.otherContactEmails,
    ).emails) {
      if (!contacts.includes(email)) {
        contacts.push(email);
      }
    }

    return contacts;
  }

  // Whether an address is one of a license's contacts.
  public static isContact(
    license: {
      email?: Email | string | null | undefined;
      otherContactEmails?: string | null | undefined;
    },
    email: string,
  ): boolean {
    return EnterpriseLicenseContacts.getContacts(license).includes(
      email.trim().toLowerCase(),
    );
  }
}
