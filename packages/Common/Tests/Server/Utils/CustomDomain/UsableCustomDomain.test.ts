import UsableCustomDomain, {
  CustomDomainForLink,
} from "../../../../Server/Utils/CustomDomain/UsableCustomDomain";
import StatusPageService from "../../../../Server/Services/StatusPageService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import StatusPageDomain from "../../../../Models/DatabaseModels/StatusPageDomain";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Which custom domain an email's link names. On an installation that issues
 * free certificates, a domain whose record is found but whose certificate
 * is not issued yet does not open over HTTPS, so it is not linked. Whether
 * the installation issues them is asked the way the server orders them:
 * a key set, or one it makes with PROVISION_SSL or
 * CUSTOM_DOMAIN_CERTIFICATES=letsencrypt (#12975). A Helm install with
 * ssl.provision on and no accountKey linked such domains before.
 */

const SETTINGS: Array<string> = [
  "LETS_ENCRYPT_ACCOUNT_KEY",
  "PROVISION_SSL",
  "CUSTOM_DOMAIN_CERTIFICATES",
];

let saved: Record<string, string | undefined> = {};

beforeEach(() => {
  saved = {};

  for (const setting of SETTINGS) {
    saved[setting] = process.env[setting];
    delete process.env[setting];
  }
});

afterEach(() => {
  for (const setting of SETTINGS) {
    if (saved[setting] === undefined) {
      delete process.env[setting];
    } else {
      process.env[setting] = saved[setting];
    }
  }

  jest.restoreAllMocks();
});

const VERIFIED: CustomDomainForLink = {
  fullDomain: "status.acme.com",
  isCnameVerified: true,
};

const ISSUED: CustomDomainForLink = {
  fullDomain: "issued.acme.com",
  isCnameVerified: true,
  isSslProvisioned: true,
};

describe("UsableCustomDomain.pick", () => {
  test("behind the operator's own proxy, a verified domain is linked", () => {
    expect(UsableCustomDomain.pick([VERIFIED])).toBe(VERIFIED);
  });

  test.each([
    ["PROVISION_SSL", "true"],
    ["CUSTOM_DOMAIN_CERTIFICATES", "letsencrypt"],
    ["LETS_ENCRYPT_ACCOUNT_KEY", "a-key"],
  ])(
    "with %s=%s, a domain still waiting for its certificate is not linked",
    (setting: string, value: string) => {
      process.env[setting] = value;

      expect(UsableCustomDomain.pick([VERIFIED])).toBeNull();
      expect(UsableCustomDomain.pick([VERIFIED, ISSUED])).toBe(ISSUED);
    },
  );

  test("a domain on its free certificate comes first, whatever the settings", () => {
    expect(UsableCustomDomain.pick([VERIFIED, ISSUED])).toBe(ISSUED);
  });

  test("the caller's own answer wins over the settings", () => {
    process.env["PROVISION_SSL"] = "true";

    expect(
      UsableCustomDomain.pick([VERIFIED], { issuesFreeCertificates: false }),
    ).toBe(VERIFIED);
  });
});

describe("StatusPageService.getUsableCustomDomain", () => {
  function domainsOfThePage(domains: Array<CustomDomainForLink>): void {
    jest.spyOn(StatusPageDomainService, "findBy").mockResolvedValue(
      domains.map((fields: CustomDomainForLink) => {
        // The row as the page's read selects it.
        return Object.assign(new StatusPageDomain(), fields);
      }) as never,
    );
  }

  test("with PROVISION_SSL on and no key, links a domain only once its certificate is issued", async () => {
    process.env["PROVISION_SSL"] = "true";
    domainsOfThePage([VERIFIED]);

    expect(
      await StatusPageService.getUsableCustomDomain(ObjectID.generate()),
    ).toBeNull();
  });

  test("behind the operator's own proxy, links the verified domain", async () => {
    domainsOfThePage([VERIFIED]);

    expect(
      (await StatusPageService.getUsableCustomDomain(ObjectID.generate()))
        ?.fullDomain,
    ).toBe("status.acme.com");
  });
});
