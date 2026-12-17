import DisposableEmailDomainsJson from "./DisposableEmailDomains.json";
import { IsBillingEnabled } from "../EnvironmentConfig";
import { DISPOSABLE_EMAIL_SIGN_UP_MESSAGE } from "../../Types/Accounts/SignInMessages";
import Email from "../../Types/Email";
import BadDataException from "../../Types/Exception/BadDataException";

/*
 * ONEUPTIME CLOUD MAKES NO ACCOUNT AT A DISPOSABLE EMAIL SERVICE.
 *
 * An account on OneUptime Cloud can start a project, and a project can run
 * monitors, workflows, runbooks and data checks that reach out to addresses
 * its members choose. Somebody abusing that needs a stream of fresh
 * accounts, and a disposable inbox (Guerrilla Mail, euploading.com and the
 * thousands like them) gives them one for nothing: a new address a request,
 * whose verification link they read from the inbox's own API. In December
 * 2026 one person signed up again and again that way, minutes after each
 * account was removed, and used the trial projects they made for abuse.
 *
 * So, on OneUptime Cloud (billing turned on), an address whose domain is a
 * known disposable email service makes no account: not by signing up with a
 * password, not by signing in with Google or Microsoft for the first time,
 * and an account's address is not changed to one. A self-hosted server makes
 * its own rules about who signs up, and is left as it was.
 *
 * DisposableEmailDomains.json is the disposable-email-domains project's
 * blocklist (github.com/disposable-email-domains/disposable-email-domains,
 * CC0 1.0), with the domains this abuse used kept in it whatever that list
 * does with them. A subdomain of a listed domain is that service too
 * (anything.guerrillamail.com). The Rust backend keeps the same list
 * (ou-security's disposable_email.rs).
 *
 * The refusal says nothing about accounts: it is the same for every address
 * at the domain, whether one has an account or not, and is given before any
 * account is looked up.
 */

const DISPOSABLE_EMAIL_DOMAINS: ReadonlySet<string> = new Set<string>(
  DisposableEmailDomainsJson as Array<string>,
);

export default class DisposableEmailDomain {
  /*
   * The domain of an address, lower case, without a trailing dot: what
   * follows its last "@". Null when there is none.
   */
  public static getDomainOf(email: Email | string): string | null {
    const address: string = email.toString().trim().toLowerCase();
    const at: number = address.lastIndexOf("@");

    if (at < 0) {
      return null;
    }

    let domain: string = address.substring(at + 1).trim();

    while (domain.endsWith(".")) {
      domain = domain.substring(0, domain.length - 1);
    }

    return domain || null;
  }

  /*
   * Whether the address's domain, or a domain it is a subdomain of, is a
   * known disposable email service. A top-level domain on its own is never
   * one.
   */
  public static isDisposable(email: Email | string): boolean {
    const domain: string | null = DisposableEmailDomain.getDomainOf(email);

    if (!domain) {
      return false;
    }

    const labels: Array<string> = domain.split(".");

    for (let i: number = 0; i < labels.length - 1; i++) {
      if (DISPOSABLE_EMAIL_DOMAINS.has(labels.slice(i).join("."))) {
        return true;
      }
    }

    return false;
  }

  // Whether this server refuses an account at the address: Cloud only.
  public static isRefusedForAccount(email: Email | string): boolean {
    return IsBillingEnabled && DisposableEmailDomain.isDisposable(email);
  }

  // Throws DISPOSABLE_EMAIL_SIGN_UP_MESSAGE when isRefusedForAccount.
  public static assertAllowedForAccount(email: Email | string): void {
    if (DisposableEmailDomain.isRefusedForAccount(email)) {
      throw new BadDataException(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE);
    }
  }
}
