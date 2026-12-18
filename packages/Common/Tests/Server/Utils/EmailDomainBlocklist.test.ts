import DatabaseConfig from "../../../Server/DatabaseConfig";
import EmailDomainBlocklist from "../../../Server/Utils/EmailDomainBlocklist";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import {
  BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
  DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
} from "../../../Types/Accounts/SignInMessages";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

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
 * THE EMAIL DOMAINS A MASTER ADMIN KEEPS FROM SIGNING UP
 * (Server/Utils/EmailDomainBlocklist, Settings > Authentication).
 *
 * The admin types the list; an address at a listed domain, or one of its
 * subdomains, makes no account, on any server. A disposable email service is
 * still refused first on OneUptime Cloud, with its own words.
 */

function blockList(list: string | null): void {
  jest
    .spyOn(DatabaseConfig, "getBlockedEmailDomains")
    .mockResolvedValue(list || "");
}

beforeEach(() => {
  setTestBillingEnabled(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("EmailDomainBlocklist.parse", () => {
  it("reads one domain a line, and commas, semicolons and spaces between them", () => {
    expect(
      EmailDomainBlocklist.parse(
        "blocked-mail.test\njunk-inbox.test, mail.school.test;example.net  example.org",
      ),
    ).toEqual([
      "blocked-mail.test",
      "junk-inbox.test",
      "mail.school.test",
      "example.net",
      "example.org",
    ]);
  });

  it("lists the domain of '@domain', '*.domain', '.domain' and a whole address", () => {
    expect(
      EmailDomainBlocklist.parse(
        "@one.example\n*.two.example\n.three.example\nsomeone@four.example",
      ),
    ).toEqual(["one.example", "two.example", "three.example", "four.example"]);
  });

  it("lowers the case, drops trailing dots, blank lines and repeats", () => {
    expect(
      EmailDomainBlocklist.parse(
        "  BLOCKED-MAIL.test.\r\n\r\n\nblocked-mail.test\n  \nJunk-Inbox.TEST  ",
      ),
    ).toEqual(["blocked-mail.test", "junk-inbox.test"]);
  });

  it("lists nothing for an empty or missing list", () => {
    expect(EmailDomainBlocklist.parse("")).toEqual([]);
    expect(EmailDomainBlocklist.parse("  \n , ; ")).toEqual([]);
    expect(EmailDomainBlocklist.parse(null)).toEqual([]);
    expect(EmailDomainBlocklist.parse(undefined)).toEqual([]);
  });
});

describe("EmailDomainBlocklist.isListed", () => {
  const listed: Array<string> = ["blocked-mail.test", "school.test"];

  it("matches the domain, in any case", () => {
    expect(EmailDomainBlocklist.isListed("a@blocked-mail.test", listed)).toBe(
      true,
    );
    expect(EmailDomainBlocklist.isListed("A@Blocked-Mail.TEST", listed)).toBe(
      true,
    );
    expect(
      EmailDomainBlocklist.isListed(new Email("a@blocked-mail.test"), listed),
    ).toBe(true);
  });

  it("matches a subdomain of a listed domain", () => {
    expect(
      EmailDomainBlocklist.isListed("a@mail.blocked-mail.test", listed),
    ).toBe(true);
    expect(EmailDomainBlocklist.isListed("a@mail.school.test", listed)).toBe(
      true,
    );
  });

  it("does not match a domain that only ends with the same letters", () => {
    expect(
      EmailDomainBlocklist.isListed("a@notblocked-mail.test", listed),
    ).toBe(false);
    expect(
      EmailDomainBlocklist.isListed("a@blocked-mail.test.au", listed),
    ).toBe(false);
  });

  it("never matches on a top-level domain alone", () => {
    expect(EmailDomainBlocklist.isListed("a@example.com", ["com"])).toBe(false);
  });

  it("matches nothing when nothing is listed, or the address has no domain", () => {
    expect(EmailDomainBlocklist.isListed("a@blocked-mail.test", [])).toBe(
      false,
    );
    expect(EmailDomainBlocklist.isListed("not-an-address", listed)).toBe(false);
  });
});

describe("EmailDomainBlocklist.getAccountRefusal", () => {
  it("refuses an address at a blocked domain, on a self-hosted server too", async () => {
    blockList("blocked-mail.test\njunk-inbox.test");

    await expect(
      EmailDomainBlocklist.getAccountRefusal("someone@blocked-mail.test"),
    ).resolves.toBe(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE);
    await expect(
      EmailDomainBlocklist.getAccountRefusal("river@Junk-Inbox.Test"),
    ).resolves.toBe(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE);
  });

  it("lets every other address through", async () => {
    blockList("blocked-mail.test");

    await expect(
      EmailDomainBlocklist.getAccountRefusal("river@example.com"),
    ).resolves.toBeNull();
  });

  it("lets everybody through while nothing is blocked", async () => {
    blockList(null);

    await expect(
      EmailDomainBlocklist.getAccountRefusal("river@blocked-mail.test"),
    ).resolves.toBeNull();
  });

  it("answers a disposable email service with its own words on OneUptime Cloud, before reading the list", async () => {
    setTestBillingEnabled(true);
    const read: jest.SpiedFunction<
      typeof DatabaseConfig.getBlockedEmailDomains
    > = jest
      .spyOn(DatabaseConfig, "getBlockedEmailDomains")
      .mockResolvedValue("mailinator.com");

    await expect(
      EmailDomainBlocklist.getAccountRefusal("someone@mailinator.com"),
    ).resolves.toBe(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE);
    expect(read).not.toHaveBeenCalled();
  });

  it("refuses a blocked domain on OneUptime Cloud too", async () => {
    setTestBillingEnabled(true);
    blockList("junk-inbox.test");

    await expect(
      EmailDomainBlocklist.getAccountRefusal("river@junk-inbox.test"),
    ).resolves.toBe(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE);
  });
});

describe("EmailDomainBlocklist.assertAllowedForAccount", () => {
  it("throws the refusal as bad data", async () => {
    blockList("blocked-mail.test");

    await expect(
      EmailDomainBlocklist.assertAllowedForAccount("someone@blocked-mail.test"),
    ).rejects.toThrow(
      new BadDataException(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE),
    );
  });

  it("returns for an address that may have an account", async () => {
    blockList("blocked-mail.test");

    await expect(
      EmailDomainBlocklist.assertAllowedForAccount("someone@example.com"),
    ).resolves.toBeUndefined();
  });
});
