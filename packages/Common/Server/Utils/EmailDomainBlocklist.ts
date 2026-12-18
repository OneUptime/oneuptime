import DatabaseConfig from "../DatabaseConfig";
import DisposableEmailDomain from "./DisposableEmailDomain";
import {
  BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
  DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
} from "../../Types/Accounts/SignInMessages";
import Email from "../../Types/Email";
import BadDataException from "../../Types/Exception/BadDataException";

/*
 * EMAIL DOMAINS A MASTER ADMIN KEEPS FROM SIGNING UP.
 *
 * Settings > Authentication has a list of email domains
 * (GlobalConfig.blockedEmailDomains). An address at one of them makes no
 * account, as an address at a disposable email service makes none on
 * OneUptime Cloud (DisposableEmailDomain): not by signing up with a password
 * (an invitation's included), not by signing in with Google or Microsoft for
 * the first time, and an account's address is not changed to one. It takes
 * effect on the next sign-up, with no restart, and holds on any server, a
 * self-hosted one too: a master admin listed the domain.
 *
 * Accounts that exist at a listed domain are left as they are: they sign in
 * as before.
 *
 * The list is what the admin typed: domains one a line, or separated by
 * commas, semicolons or spaces. "@example.com", "*.example.com" and an
 * address pasted whole ("someone@example.com") each list example.com. A
 * subdomain of a listed domain is listed too (mail.example.com), as with
 * the disposable list; a top-level domain on its own never matches.
 *
 * The refusal says nothing about accounts: it is the same for every address
 * at the domain, whether one has an account or not, and is given before any
 * account is looked up.
 */
export default class EmailDomainBlocklist {
  // The domains a list names, lower case, each once, in the order typed.
  public static parse(list: string | null | undefined): Array<string> {
    if (!list) {
      return [];
    }

    const domains: Array<string> = [];

    for (const entry of list.split(/[\s,;]+/)) {
      let domain: string = entry.trim().toLowerCase();

      const at: number = domain.lastIndexOf("@");

      if (at >= 0) {
        domain = domain.substring(at + 1);
      }

      while (domain.startsWith("*.") || domain.startsWith(".")) {
        domain = domain.substring(domain.startsWith("*.") ? 2 : 1);
      }

      while (domain.endsWith(".")) {
        domain = domain.substring(0, domain.length - 1);
      }

      if (domain && !domains.includes(domain)) {
        domains.push(domain);
      }
    }

    return domains;
  }

  /*
   * Whether the address's domain, or a domain it is a subdomain of, is in
   * `domains` (as parse gives them). A top-level domain on its own is never
   * one.
   */
  public static isListed(
    email: Email | string,
    domains: ReadonlyArray<string>,
  ): boolean {
    const domain: string | null = DisposableEmailDomain.getDomainOf(email);

    if (!domain || domains.length === 0) {
      return false;
    }

    const listed: ReadonlySet<string> = new Set<string>(domains);
    const labels: Array<string> = domain.split(".");

    for (let i: number = 0; i < labels.length - 1; i++) {
      if (listed.has(labels.slice(i).join("."))) {
        return true;
      }
    }

    return false;
  }

  // Whether the address is at a domain a master admin blocked.
  public static async isBlocked(email: Email | string): Promise<boolean> {
    return EmailDomainBlocklist.isListed(
      email,
      EmailDomainBlocklist.parse(await DatabaseConfig.getBlockedEmailDomains()),
    );
  }

  /*
   * What an address that may not have an account is told, or null when it
   * may have one: a disposable email service's (OneUptime Cloud only), then
   * a domain a master admin blocked.
   */
  public static async getAccountRefusal(
    email: Email | string,
  ): Promise<string | null> {
    if (DisposableEmailDomain.isRefusedForAccount(email)) {
      return DISPOSABLE_EMAIL_SIGN_UP_MESSAGE;
    }

    if (await EmailDomainBlocklist.isBlocked(email)) {
      return BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
    }

    return null;
  }

  // Throws what getAccountRefusal says, when it says anything.
  public static async assertAllowedForAccount(
    email: Email | string,
  ): Promise<void> {
    const refusal: string | null =
      await EmailDomainBlocklist.getAccountRefusal(email);

    if (refusal) {
      throw new BadDataException(refusal);
    }
  }
}
