import DisposableEmailDomain from "../../../Server/Utils/DisposableEmailDomain";
import DisposableEmailDomainsJson from "../../../Server/Utils/DisposableEmailDomains.json";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import { DISPOSABLE_EMAIL_SIGN_UP_MESSAGE } from "../../../Types/Accounts/SignInMessages";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import { beforeEach, describe, expect, it } from "@jest/globals";

jest.mock("../../../Server/EnvironmentConfig", () => {
  const flag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return flag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

/*
 * OneUptime Cloud makes no account at a disposable email service
 * (Server/Utils/DisposableEmailDomain). In December 2026 somebody signed up
 * again and again with euploading.com and Guerrilla Mail inboxes, minutes
 * after each account was removed, each account starting a project to probe
 * OneUptime's own network from.
 */

const DOMAINS: Array<string> = DisposableEmailDomainsJson as Array<string>;

const DOMAIN_PATTERN: RegExp =
  /^(?=.{1,253}$)([a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]$/;

beforeEach(() => {
  setTestBillingEnabled(true);
});

describe("DisposableEmailDomain.isDisposable", () => {
  it("knows the domains the December 2026 sign-ups used (the regression)", () => {
    expect(
      DisposableEmailDomain.isDisposable("p68349861beo8vx@euploading.com"),
    ).toBe(true);
    expect(
      DisposableEmailDomain.isDisposable("fccfjhyw@guerrillamailblock.com"),
    ).toBe(true);
    expect(DisposableEmailDomain.isDisposable("someone@sharklasers.com")).toBe(
      true,
    );
  });

  it("knows the well-known disposable inbox services", () => {
    for (const domain of [
      "mailinator.com",
      "yopmail.com",
      "10minutemail.com",
      "temp-mail.org",
      "grr.la",
    ]) {
      expect(DisposableEmailDomain.isDisposable(`someone@${domain}`)).toBe(
        true,
      );
    }
  });

  it("reads an Email as it reads its text", () => {
    expect(
      DisposableEmailDomain.isDisposable(
        new Email("p68349861beo8vx@euploading.com"),
      ),
    ).toBe(true);
    expect(
      DisposableEmailDomain.isDisposable(new Email("someone@oneuptime.com")),
    ).toBe(false);
  });

  it("reads the domain in any case, with spaces around it or a trailing dot", () => {
    expect(DisposableEmailDomain.isDisposable("Someone@EUPLOADING.COM")).toBe(
      true,
    );
    expect(
      DisposableEmailDomain.isDisposable("  someone@euploading.com  "),
    ).toBe(true);
    expect(DisposableEmailDomain.isDisposable("someone@euploading.com.")).toBe(
      true,
    );
  });

  it("takes a subdomain of a listed domain for that service", () => {
    expect(
      DisposableEmailDomain.isDisposable("someone@mail.guerrillamail.com"),
    ).toBe(true);
    expect(
      DisposableEmailDomain.isDisposable("someone@a.b.euploading.com"),
    ).toBe(true);
  });

  it("reads the domain after the last @", () => {
    expect(
      DisposableEmailDomain.isDisposable('"a@gmail.com"@euploading.com'),
    ).toBe(true);
    expect(
      DisposableEmailDomain.isDisposable('"a@euploading.com"@gmail.com'),
    ).toBe(false);
  });

  it("does not take a domain that only ends in a listed domain's text, or holds it", () => {
    expect(
      DisposableEmailDomain.isDisposable("someone@not-sharklasers.com"),
    ).toBe(false);
    expect(
      DisposableEmailDomain.isDisposable("someone@euploading.com.example.org"),
    ).toBe(false);
  });

  it("leaves everyday and work domains alone", () => {
    for (const domain of [
      "gmail.com",
      "googlemail.com",
      "outlook.com",
      "hotmail.com",
      "yahoo.com",
      "icloud.com",
      "proton.me",
      "protonmail.com",
      "fastmail.com",
      "oneuptime.com",
      "example.com",
      "searchatlas.com",
    ]) {
      expect(DisposableEmailDomain.isDisposable(`someone@${domain}`)).toBe(
        false,
      );
    }
  });

  it("never takes a top-level domain on its own, or a value with no domain", () => {
    expect(DisposableEmailDomain.isDisposable("someone@com")).toBe(false);
    expect(DisposableEmailDomain.isDisposable("someone@")).toBe(false);
    expect(DisposableEmailDomain.isDisposable("euploading.com")).toBe(false);
    expect(DisposableEmailDomain.isDisposable("")).toBe(false);
  });
});

describe("DisposableEmailDomain.getDomainOf", () => {
  it("is the lower-case domain after the last @, without trailing dots", () => {
    expect(DisposableEmailDomain.getDomainOf("A@Mail.Example.COM..")).toBe(
      "mail.example.com",
    );
    expect(DisposableEmailDomain.getDomainOf("no-at-sign")).toBeNull();
    expect(DisposableEmailDomain.getDomainOf("someone@")).toBeNull();
  });
});

describe("DisposableEmailDomain on OneUptime Cloud and self-hosted", () => {
  it("refuses an account at a disposable address on OneUptime Cloud", () => {
    setTestBillingEnabled(true);

    expect(
      DisposableEmailDomain.isRefusedForAccount("someone@euploading.com"),
    ).toBe(true);

    let refusal: unknown = null;

    try {
      DisposableEmailDomain.assertAllowedForAccount("someone@euploading.com");
    } catch (error) {
      refusal = error;
    }

    expect(refusal).toBeInstanceOf(BadDataException);
    expect((refusal as BadDataException).message).toBe(
      DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
    );
  });

  it("lets every other address through on OneUptime Cloud", () => {
    setTestBillingEnabled(true);

    expect(DisposableEmailDomain.isRefusedForAccount("someone@gmail.com")).toBe(
      false,
    );
    expect(() => {
      DisposableEmailDomain.assertAllowedForAccount("someone@gmail.com");
    }).not.toThrow();
  });

  it("refuses nobody on a self-hosted server, which makes its own rules", () => {
    setTestBillingEnabled(false);

    expect(
      DisposableEmailDomain.isRefusedForAccount("someone@euploading.com"),
    ).toBe(false);
    expect(() => {
      DisposableEmailDomain.assertAllowedForAccount("someone@euploading.com");
    }).not.toThrow();
  });
});

describe("DisposableEmailDomains.json", () => {
  it("holds thousands of domains, each a lower-case domain name, sorted and once", () => {
    expect(DOMAINS.length).toBeGreaterThan(10000);

    for (const domain of DOMAINS) {
      expect(domain).toMatch(DOMAIN_PATTERN);
    }

    expect([...DOMAINS].sort()).toEqual(DOMAINS);
    expect(new Set(DOMAINS).size).toBe(DOMAINS.length);
  });

  it("holds the domains the December 2026 sign-ups used", () => {
    expect(DOMAINS).toEqual(
      expect.arrayContaining(["euploading.com", "guerrillamailblock.com"]),
    );
  });

  it("holds no everyday email provider and no domain of OneUptime's", () => {
    for (const domain of [
      "gmail.com",
      "googlemail.com",
      "outlook.com",
      "hotmail.com",
      "live.com",
      "msn.com",
      "yahoo.com",
      "aol.com",
      "icloud.com",
      "me.com",
      "proton.me",
      "protonmail.com",
      "fastmail.com",
      "zoho.com",
      "gmx.com",
      "yandex.com",
      "mail.ru",
      "qq.com",
      "163.com",
      "oneuptime.com",
      "example.com",
      "example.org",
    ]) {
      expect(DOMAINS).not.toContain(domain);
    }
  });
});
