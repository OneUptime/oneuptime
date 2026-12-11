import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";

type AsyncMockFunction = (...args: Array<unknown>) => Promise<unknown>;

const mockEnterpriseLicenseService: {
  findOneById: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findOneById: jest.fn<AsyncMockFunction>(),
};

jest.mock("Common/Server/Services/EnterpriseLicenseService", () => {
  return { __esModule: true, default: mockEnterpriseLicenseService };
});

jest.mock("Common/Server/Services/EnterpriseLicenseAccessLinkService", () => {
  const kit: typeof import("./CustomerAccessTestKit") = jest.requireActual(
    "./CustomerAccessTestKit",
  ) as typeof import("./CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeAccessLinks };
});

import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import { ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import ObjectID from "Common/Types/ObjectID";
import LicensePageLinks, {
  LicensePageLink,
  OpenedLicensePage,
} from "../../../../Server/LicenseServer/CustomerAccess/LicensePageLinks";
import {
  fakeAccessLinks,
  resetFakeStores,
  setStoreTime,
  StoredRow,
  tokenOfPageUrl,
} from "./CustomerAccessTestKit";

/*
 * THE LINKS TO A LICENSE'S PAGE (#13779).
 *
 * The license key is a bearer secret, and so is a link that shows it: 256
 * random bits, kept only as their hash, for one contact, for two weeks,
 * revocable - and a link that opens nothing opens nothing in the same way,
 * whatever the reason.
 */

const NOW: Date = new Date("2026-09-02T12:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const LICENSE_ID: ObjectID = new ObjectID(
  "00000000-0000-4000-8000-0000000000aa",
);
const OTHER_LICENSE_ID: ObjectID = new ObjectID(
  "00000000-0000-4000-8000-0000000000bb",
);

let license: EnterpriseLicense | null;

const makeLicense: (data?: {
  email?: string;
  otherContactEmails?: string;
}) => EnterpriseLicense = (data?: {
  email?: string;
  otherContactEmails?: string;
}): EnterpriseLicense => {
  return Object.assign(new EnterpriseLicense(), {
    _id: LICENSE_ID.toString(),
    companyName: "Acme Inc",
    email: data?.email ?? "buyer@acme.com",
    otherContactEmails: data?.otherContactEmails ?? "it@acme.com",
    licenseKey: "abcd-license-wxyz",
    expiresAt: new Date("2027-09-01T00:00:00.000Z"),
  });
};

const createLink: (email?: string) => Promise<LicensePageLink> = async (
  email: string = "buyer@acme.com",
): Promise<LicensePageLink> => {
  return await LicensePageLinks.create({
    licenseId: LICENSE_ID,
    email,
    now: NOW,
  });
};

beforeEach(() => {
  resetFakeStores();
  setStoreTime(NOW);
  license = makeLicense();
  mockEnterpriseLicenseService.findOneById.mockReset();
  mockEnterpriseLicenseService.findOneById.mockImplementation(
    async (): Promise<unknown> => {
      return license;
    },
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a link's token", () => {
  test("is 256 random bits, as 64 hex characters, never the same twice", () => {
    const tokens: Set<string> = new Set<string>();

    for (let i: number = 0; i < 200; i++) {
      const token: string = LicensePageLinks.generateToken();
      expect(token).toMatch(/^[0-9a-f]{64}$/);
      tokens.add(token);
    }

    expect(tokens.size).toBe(200);
  });

  test("is kept as its SHA-256 hash", () => {
    const token: string = LicensePageLinks.generateToken();

    expect(LicensePageLinks.hashToken(token)).toBe(
      crypto.createHash("sha256").update(token, "utf8").digest("hex"),
    );
    expect(LicensePageLinks.hashToken(token)).not.toContain(token);
  });

  test("only a value of a token's shape is looked up", () => {
    const token: string = LicensePageLinks.generateToken();

    expect(LicensePageLinks.isToken(token)).toBe(true);

    for (const value of [
      undefined,
      null,
      42,
      { token },
      [token],
      "",
      token.slice(1),
      `${token}0`,
      token.toUpperCase(),
      `${token.slice(0, 63)}g`,
      `../${token.slice(3)}`,
    ]) {
      expect({ value, isToken: LicensePageLinks.isToken(value) }).toEqual({
        value,
        isToken: false,
      });
    }
  });
});

describe("making a link", () => {
  test("keeps the hash, the contact and when it stops working - never the token", async () => {
    const link: LicensePageLink = await createLink();
    const token: string = tokenOfPageUrl(link.url);

    expect(link.token).toBe(token);
    expect(link.expiresAt).toEqual(
      new Date(
        NOW.getTime() + ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS * DAY_IN_MS,
      ),
    );
    expect(fakeAccessLinks.rows).toHaveLength(1);

    const row: StoredRow = fakeAccessLinks.rows[0]!;

    expect(row["tokenHash"]).toBe(LicensePageLinks.hashToken(token));
    expect(String(row["email"])).toBe("buyer@acme.com");
    expect(String(row["enterpriseLicenseId"])).toBe(LICENSE_ID.toString());
    expect(JSON.stringify(fakeAccessLinks.rows)).not.toContain(token);
  });

  test("its address is the Accounts app's license page, with the token in the path", async () => {
    const link: LicensePageLink = await createLink();

    expect(new URL(link.url).pathname).toBe(
      `/accounts/enterprise-license/${link.token}`,
    );
    expect(new URL(link.url).search).toBe("");
    expect(new URL(await LicensePageLinks.getPageUrl()).pathname).toBe(
      "/accounts/enterprise-license",
    );
  });
});

describe("opening the page with a link", () => {
  test("a link that works opens its license, for the contact it was sent to", async () => {
    const link: LicensePageLink = await createLink("it@acme.com");

    const opened: OpenedLicensePage | null = await LicensePageLinks.open({
      token: link.token,
      now: new Date(NOW.getTime() + DAY_IN_MS),
    });

    expect(opened?.email).toBe("it@acme.com");
    expect(opened?.license.id?.toString()).toBe(LICENSE_ID.toString());
    expect(
      fakeAccessLinks.findOneBy.mock.calls[0]?.[0] as unknown,
    ).toMatchObject({
      query: { tokenHash: LicensePageLinks.hashToken(link.token) },
    });
  });

  test("a value that is not a token is never looked up", async () => {
    expect(await LicensePageLinks.open({ token: "' OR 1=1 --" })).toBeNull();
    expect(await LicensePageLinks.open({ token: { $ne: null } })).toBeNull();
    expect(fakeAccessLinks.findOneBy).not.toHaveBeenCalled();
  });

  test("a token never made opens nothing", async () => {
    await createLink();

    expect(
      await LicensePageLinks.open({
        token: LicensePageLinks.generateToken(),
        now: NOW,
      }),
    ).toBeNull();
  });

  test("an expired link opens nothing, from the moment it expires", async () => {
    const link: LicensePageLink = await createLink();

    expect(
      await LicensePageLinks.open({
        token: link.token,
        now: new Date(link.expiresAt.getTime() - 1),
      }),
    ).not.toBeNull();
    expect(
      await LicensePageLinks.open({ token: link.token, now: link.expiresAt }),
    ).toBeNull();
  });

  test("a revoked link opens nothing", async () => {
    const link: LicensePageLink = await createLink();

    await LicensePageLinks.revokeAll({ licenseId: LICENSE_ID, now: NOW });

    expect(
      await LicensePageLinks.open({ token: link.token, now: NOW }),
    ).toBeNull();
  });

  test("a link of an address that is no longer a contact of the license opens nothing", async () => {
    const link: LicensePageLink = await createLink("it@acme.com");

    license = makeLicense({ otherContactEmails: "ops@acme.com" });

    expect(
      await LicensePageLinks.open({ token: link.token, now: NOW }),
    ).toBeNull();
  });

  test("a link of a deleted license opens nothing", async () => {
    const link: LicensePageLink = await createLink();

    license = null;

    expect(
      await LicensePageLinks.open({ token: link.token, now: NOW }),
    ).toBeNull();
  });
});

describe("revoking a license's links", () => {
  test("stops every link of the license that still works, and answers how many", async () => {
    const first: LicensePageLink = await createLink("buyer@acme.com");
    const second: LicensePageLink = await createLink("it@acme.com");
    const otherLicense: LicensePageLink = await LicensePageLinks.create({
      licenseId: OTHER_LICENSE_ID,
      email: "buyer@acme.com",
      now: NOW,
    });

    // One that had expired already is not counted.
    await LicensePageLinks.create({
      licenseId: LICENSE_ID,
      email: "buyer@acme.com",
      now: new Date(NOW.getTime() - 30 * DAY_IN_MS),
    });

    const revoked: number = await LicensePageLinks.revokeAll({
      licenseId: LICENSE_ID,
      now: NOW,
    });

    expect(revoked).toBe(2);

    for (const link of [first, second]) {
      expect(
        await LicensePageLinks.open({ token: link.token, now: NOW }),
      ).toBeNull();
    }

    // Another license's link still works.
    mockEnterpriseLicenseService.findOneById.mockResolvedValueOnce(
      Object.assign(makeLicense(), { _id: OTHER_LICENSE_ID.toString() }),
    );

    expect(
      await LicensePageLinks.open({ token: otherLicense.token, now: NOW }),
    ).not.toBeNull();
  });

  test("a second revoke finds nothing more to revoke", async () => {
    await createLink();

    expect(
      await LicensePageLinks.revokeAll({ licenseId: LICENSE_ID, now: NOW }),
    ).toBe(1);
    expect(
      await LicensePageLinks.revokeAll({ licenseId: LICENSE_ID, now: NOW }),
    ).toBe(0);
  });
});
