import {
  CUSTOM_DOMAIN_RECORD_TYPE,
  CUSTOM_DOMAIN_STATUS,
  CUSTOM_DOMAIN_VERIFIED_NEXT,
  CustomDomainCopy,
  CustomDomainInstallation,
  CustomDomainKindCopy,
  CustomDomainState,
  CustomDomainStateInput,
  DASHBOARD_CUSTOM_DOMAIN_COPY,
  DNS_SETUP_TEST_IDS,
  FREE_CERTIFICATE_INSTALLATION,
  getCustomDomainCertificateError,
  getCustomDomainState,
  getUploadedCertificateExpiry,
  isCustomDomainDnsSetupAvailable,
  STATUS_PAGE_CUSTOM_DOMAIN_COPY,
  STATUS_TEST_IDS,
  UPLOADED_CERTIFICATE_EXPIRY_NOTE,
} from "../../FeatureSet/Dashboard/src/Components/CustomDomain/CustomDomainCopy";
import Protocol from "Common/Types/API/Protocol";
import { CustomDomainCertificateStatus } from "Common/Types/CustomDomain/CustomDomainVerification";
import { CustomDomainCertificate } from "Common/Types/CustomDomain/CustomDomainCertificates";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * A custom domain - a status page's or a dashboard's: add it, the DNS record
 * opens right away, and the free certificate is issued without a button.
 *
 * It took four actions in two places: verify the domain in Project
 * Settings, add the custom domain in two steps, find "Add CNAME" - which
 * added nothing - and then "Order Free SSL", while the Status column said
 * "Action Required: Please order SSL certificate." for an order the worker
 * placed on its own anyway. Three timings disagreed: three hours in the
 * order dialog, one hour in the Status column, thirty minutes for an
 * uploaded certificate. Status pages lost all of that first, and dashboards
 * kept it, because each page had its own copy of the table.
 *
 * This holds both pages, their one shared table, its copy and its
 * translations to the flow: one state machine, one timing, no button to
 * order a certificate, and every sentence in all seventeen languages.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const STATUS_PAGE_PAGE: string = path.join(
  DASHBOARD_SRC,
  "Pages",
  "StatusPages",
  "View",
  "Domains.tsx",
);

const DASHBOARD_PAGE: string = path.join(
  DASHBOARD_SRC,
  "Pages",
  "Dashboards",
  "View",
  "CustomDomains.tsx",
);

const COMPONENT_DIR: string = path.join(
  DASHBOARD_SRC,
  "Components",
  "CustomDomain",
);

const TABLE: string = path.join(COMPONENT_DIR, "CustomDomainsTable.tsx");
const KINDS: string = path.join(COMPONENT_DIR, "CustomDomainKinds.ts");
const DIALOG: string = path.join(
  COMPONENT_DIR,
  "CustomDomainDnsSetupModal.tsx",
);

const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");

const OTHER_LOCALES: Array<string> = [...DASHBOARD_LANGUAGES];

// Without its comments, collapsed to one line.
function readSource(file: string): string {
  return fs
    .readFileSync(file, "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|[^:])\/\/.*$/gm, "$1")
    .replace(/\s+/g, " ");
}

function readLocale(locale: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, string>;
}

const KIND_COPIES: Array<[string, CustomDomainKindCopy]> = [
  ["status page", STATUS_PAGE_CUSTOM_DOMAIN_COPY],
  ["dashboard", DASHBOARD_CUSTOM_DOMAIN_COPY],
];

/*
 * Every sentence this flow shows, from the copy module. The example
 * addresses (status.example.com) are hostnames, drawn as they are.
 */
const SENTENCES: Array<string> = [
  ...Object.values(CUSTOM_DOMAIN_STATUS),
  ...Object.values(CUSTOM_DOMAIN_VERIFIED_NEXT),
  ...Object.values(CustomDomainCopy),
  ...Object.values(STATUS_PAGE_CUSTOM_DOMAIN_COPY),
  ...Object.values(DASHBOARD_CUSTOM_DOMAIN_COPY),
].filter((sentence: string): boolean => {
  return ![
    STATUS_PAGE_CUSTOM_DOMAIN_COPY.addressPlaceholder,
    DASHBOARD_CUSTOM_DOMAIN_COPY.addressPlaceholder,
  ].includes(sentence);
});

/*
 * Words and sentences the flow shares with the rest of the Dashboard, or
 * took over from the pages it replaced, whose translations were there - or
 * not - before it: "Name" reads "Name" in German.
 */
const SHARED: Array<string> = [
  CustomDomainCopy.dnsSetupRecordType,
  CustomDomainCopy.dnsSetupRecordName,
  CustomDomainCopy.dnsSetupRecordValue,
  CustomDomainCopy.dnsSetupClose,
  CustomDomainCopy.dnsSetupDone,
  CustomDomainCopy.cardDescriptionNotEnabled,
  CustomDomainCopy.reissueRateLimit,
  // Add Custom Domain's field and button: the Dashboard's own words.
  CustomDomainCopy.addAddressTitle,
  CustomDomainCopy.addSubmit,
  // The card's guide link: the words every guided setup links its guide with.
  CustomDomainCopy.guideLink,
  ...KIND_COPIES.flatMap(([, copy]: [string, CustomDomainKindCopy]) => {
    return [
      copy.dnsSetupNotEnabled,
      copy.reissueTitle,
      copy.reissueDescription,
    ];
  }),
];

// The sentences this flow brought, each translated in every language.
const NEW_SENTENCES: Array<string> = SENTENCES.filter((sentence: string) => {
  return !SHARED.includes(sentence);
});

describe("where a custom domain is on its way to HTTPS", () => {
  test.each([
    [
      "not verified yet",
      { isCnameVerified: false },
      CustomDomainState.WaitingForDns,
    ],
    [
      "not verified yet, with an uploaded certificate",
      { isCnameVerified: false, isCustomCertificate: true },
      CustomDomainState.WaitingForDns,
    ],
    [
      "verified, on an uploaded certificate",
      { isCnameVerified: true, isCustomCertificate: true },
      CustomDomainState.UsesUploadedCertificate,
    ],
    [
      "verified, its certificate not ordered yet",
      { isCnameVerified: true },
      CustomDomainState.IssuingCertificate,
    ],
    [
      "verified, its certificate ordered but not served yet",
      { isCnameVerified: true, isSslProvisioned: false },
      CustomDomainState.IssuingCertificate,
    ],
    [
      "verified and served",
      { isCnameVerified: true, isSslProvisioned: true },
      CustomDomainState.CertificateIssued,
    ],
  ])("%s", (_name: string, domain: CustomDomainStateInput, state: string) => {
    expect(getCustomDomainState(domain)).toBe(state);
  });

  test("the Status column reads one sentence per state: the brief's four, and three that say what failed", () => {
    expect(CUSTOM_DOMAIN_STATUS).toEqual({
      [CustomDomainState.WaitingForDns]:
        "Waiting for DNS: add the CNAME record.",
      [CustomDomainState.UsesUploadedCertificate]:
        "Uses your uploaded certificate.",
      [CustomDomainState.IssuingCertificate]:
        "Issuing a free certificate, usually within 15 minutes.",
      [CustomDomainState.CertificateFailed]:
        "Could not issue a free certificate yet. We keep trying.",
      [CustomDomainState.CertificateExpired]:
        "Certificate expired. We keep trying to renew it.",
      [CustomDomainState.CertificateIssued]:
        "Certificate issued, renews automatically.",
      [CustomDomainState.RenewalFailed]:
        "Certificate issued, but renewing it failed. We keep trying.",
      [CustomDomainState.VerifiedWithoutFreeCertificate]:
        "Verified. Uses your own proxy's HTTPS.",
      [CustomDomainState.UploadedCertificateExpiring]:
        "Uploaded certificate expires soon. Upload a renewed one.",
      [CustomDomainState.UploadedCertificateExpired]:
        "Uploaded certificate expired. Upload a renewed one.",
    });
  });

  /*
   * #12972: a domain served with the certificate its owner uploaded says
   * when that certificate expires within 30 days, or has, and to upload a
   * renewed one - the date under it, in the reader's own way.
   */
  describe("a certificate its owner uploaded", () => {
    const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

    const inDays: (days: number) => Date = (days: number): Date => {
      return new Date(NOW.getTime() + days * 24 * 60 * 60 * 1000);
    };

    const stateOf: (
      expiresAt: Date | string | null | undefined,
    ) => CustomDomainState = (
      expiresAt: Date | string | null | undefined,
    ): CustomDomainState => {
      return getCustomDomainState(
        {
          isCnameVerified: true,
          isCustomCertificate: true,
          customCertificateExpiresAt: expiresAt,
        },
        undefined,
        NOW,
      );
    };

    test.each([
      [
        "with 90 days left is in use",
        90,
        CustomDomainState.UsesUploadedCertificate,
      ],
      [
        "with 31 days left is in use",
        31,
        CustomDomainState.UsesUploadedCertificate,
      ],
      [
        "with 20 days left expires soon",
        20,
        CustomDomainState.UploadedCertificateExpiring,
      ],
      [
        "with 5 days left expires soon",
        5,
        CustomDomainState.UploadedCertificateExpiring,
      ],
      [
        "that expired yesterday has expired",
        -1,
        CustomDomainState.UploadedCertificateExpired,
      ],
    ])("one %s", (_name: string, days: number, state: CustomDomainState) => {
      expect(stateOf(inDays(days))).toBe(state);
    });

    test("its expiry as the API answers it, in text, reads the same; one not known is in use", () => {
      expect(stateOf(inDays(10).toISOString())).toBe(
        CustomDomainState.UploadedCertificateExpiring,
      );
      expect(stateOf(null)).toBe(CustomDomainState.UsesUploadedCertificate);
      expect(stateOf(undefined)).toBe(
        CustomDomainState.UsesUploadedCertificate,
      );
    });

    test("the date goes under the two states about it, and under no other", () => {
      expect(
        getUploadedCertificateExpiry(
          CustomDomainState.UploadedCertificateExpiring,
          { customCertificateExpiresAt: inDays(20).toISOString() },
        ),
      ).toEqual(inDays(20));
      expect(
        getUploadedCertificateExpiry(
          CustomDomainState.UploadedCertificateExpired,
          { customCertificateExpiresAt: inDays(-1) },
        ),
      ).toEqual(inDays(-1));
      expect(
        getUploadedCertificateExpiry(
          CustomDomainState.UsesUploadedCertificate,
          { customCertificateExpiresAt: inDays(90) },
        ),
      ).toBeUndefined();
      expect(UPLOADED_CERTIFICATE_EXPIRY_NOTE).toEqual({
        expiring: "It expires on {{date}}.",
        expired: "It expired on {{date}}.",
      });
      expect(STATUS_TEST_IDS.uploadedCertificateExpiry).toBe(
        "custom-domain-status-uploaded-certificate-expiry",
      );
    });
  });

  /*
   * One short sentence, as a status cell holds: the longest is about the
   * length of "Certificate issued, but renewing it failed. We keep trying."
   * The verified-without-free-certificates one was a 127-character
   * paragraph that ran out of the column mid-word.
   */
  test("every state is a sentence short enough for its column", () => {
    for (const sentence of Object.values(CUSTOM_DOMAIN_STATUS)) {
      expect([sentence, sentence.length <= 60]).toEqual([sentence, true]);
    }
  });

  test("Check now has a sentence for every certificate status the server answers", () => {
    expect(Object.keys(CUSTOM_DOMAIN_VERIFIED_NEXT).sort()).toEqual(
      Object.values(CustomDomainCertificateStatus).sort(),
    );
  });

  /*
   * A failing domain is no longer retried every 15 minutes - it waits longer
   * after each failure - so the dialog no longer promises that timing.
   */
  test("a failed order says the certificate is retried automatically, without promising a timing", () => {
    const failed: string =
      CUSTOM_DOMAIN_VERIFIED_NEXT[CustomDomainCertificateStatus.Failed];

    expect(failed).toBe(
      "We could not issue a free SSL certificate for {{domain}} yet. We keep trying automatically.",
    );
    expect(failed).not.toMatch(/\d+ (?:minutes?|hours?)/);
  });
});

/*
 * What the domain row cannot say comes from the certificates route: the
 * certificate's expiry and the last failed order. Without it - not loaded
 * yet, or the request failed - the row alone decides, as it always did.
 */
describe("where a custom domain is, with its certificate", () => {
  const NOW: Date = new Date("2026-10-03T12:00:00.000Z");
  const IN_TWO_MONTHS: Date = new Date("2026-12-03T12:00:00.000Z");
  const YESTERDAY: Date = new Date("2026-10-02T12:00:00.000Z");
  const ERROR: string = "Unable to order certificate for status.acme.com.";

  const VERIFIED: CustomDomainStateInput = { isCnameVerified: true };
  const SERVED: CustomDomainStateInput = {
    isCnameVerified: true,
    isSslOrdered: true,
    isSslProvisioned: true,
  };

  function certificate(
    data: Partial<CustomDomainCertificate>,
  ): CustomDomainCertificate {
    return { domainId: "domain-id", ...data };
  }

  test.each([
    [
      "verified, no certificate, and its last order failed",
      VERIFIED,
      certificate({ lastOrderError: ERROR }),
      CustomDomainState.CertificateFailed,
    ],
    [
      "verified, no certificate, nothing failed",
      VERIFIED,
      certificate({}),
      CustomDomainState.IssuingCertificate,
    ],
    [
      "its certificate has expired",
      SERVED,
      certificate({ expiresAt: YESTERDAY }),
      CustomDomainState.CertificateExpired,
    ],
    [
      "its certificate has expired, and its renewal failed",
      SERVED,
      certificate({ expiresAt: YESTERDAY, lastOrderError: ERROR }),
      CustomDomainState.CertificateExpired,
    ],
    [
      "served, and its last renewal failed",
      SERVED,
      certificate({ expiresAt: IN_TWO_MONTHS, lastOrderError: ERROR }),
      CustomDomainState.RenewalFailed,
    ],
    [
      "served, nothing failed",
      SERVED,
      certificate({ expiresAt: IN_TWO_MONTHS }),
      CustomDomainState.CertificateIssued,
    ],
    [
      "a certificate not written out yet",
      { isCnameVerified: true, isSslOrdered: true },
      certificate({ expiresAt: IN_TWO_MONTHS }),
      CustomDomainState.IssuingCertificate,
    ],
    [
      "marked provisioned, but no certificate in the table: never issued",
      SERVED,
      certificate({}),
      CustomDomainState.IssuingCertificate,
    ],
    [
      "not verified, whatever its certificate",
      { isCnameVerified: false },
      certificate({ expiresAt: YESTERDAY, lastOrderError: ERROR }),
      CustomDomainState.WaitingForDns,
    ],
    [
      "on an uploaded certificate, whatever the free one",
      { isCnameVerified: true, isCustomCertificate: true },
      certificate({ expiresAt: YESTERDAY, lastOrderError: ERROR }),
      CustomDomainState.UsesUploadedCertificate,
    ],
  ])(
    "%s",
    (
      _name: string,
      domain: CustomDomainStateInput,
      domainCertificate: CustomDomainCertificate,
      state: CustomDomainState,
    ) => {
      expect(getCustomDomainState(domain, domainCertificate, NOW)).toBe(state);
    },
  );

  test("the failure is shown under the states that are about one, and only there", () => {
    const failed: CustomDomainCertificate = certificate({
      lastOrderError: ERROR,
    });

    for (const state of [
      CustomDomainState.CertificateFailed,
      CustomDomainState.CertificateExpired,
      CustomDomainState.RenewalFailed,
    ]) {
      expect(getCustomDomainCertificateError(state, failed)).toBe(ERROR);
    }

    for (const state of [
      CustomDomainState.WaitingForDns,
      CustomDomainState.UsesUploadedCertificate,
      CustomDomainState.IssuingCertificate,
      CustomDomainState.CertificateIssued,
    ]) {
      expect(getCustomDomainCertificateError(state, failed)).toBeUndefined();
    }

    expect(
      getCustomDomainCertificateError(
        CustomDomainState.CertificateExpired,
        certificate({ expiresAt: YESTERDAY }),
      ),
    ).toBeUndefined();
  });

  /*
   * DNS Setup, whose Check now orders the certificate, is the retry path of
   * a domain whose free certificate is not in place.
   */
  test.each([
    ["not verified", { isCnameVerified: false }, undefined, true],
    ["verified, not ordered yet", VERIFIED, undefined, true],
    [
      "ordered, its order failing (the certificate went missing)",
      { isCnameVerified: true, isSslOrdered: true },
      certificate({ lastOrderError: ERROR }),
      true,
    ],
    [
      "ordered, its certificate expired",
      SERVED,
      certificate({ expiresAt: YESTERDAY }),
      true,
    ],
    [
      "served, its last renewal failed: renewal retries on its own",
      SERVED,
      certificate({ expiresAt: IN_TWO_MONTHS, lastOrderError: ERROR }),
      false,
    ],
    ["served", SERVED, certificate({ expiresAt: IN_TWO_MONTHS }), false],
    ["ordered, its certificate not known yet", SERVED, undefined, false],
    [
      "on an uploaded certificate",
      { isCnameVerified: true, isCustomCertificate: true },
      certificate({ lastOrderError: ERROR }),
      false,
    ],
  ])(
    "DNS Setup when %s: %s",
    (
      _name: string,
      domain: CustomDomainStateInput,
      domainCertificate: CustomDomainCertificate | undefined,
      offered: boolean,
    ) => {
      expect(
        isCustomDomainDnsSetupAvailable(domain, domainCertificate, NOW),
      ).toBe(offered);
    },
  );

  test("the Status column's test ids are distinct", () => {
    expect(new Set(Object.values(STATUS_TEST_IDS)).size).toBe(
      Object.values(STATUS_TEST_IDS).length,
    );
  });
});

describe("the copy", () => {
  /*
   * Three hours, one hour and thirty minutes used to be promised for the
   * same certificate. The sweeps run every 15 minutes, nginx writes new
   * certificates every 15 minutes, and that is the one timing now.
   */
  test("gives one timing, 15 minutes, everywhere it gives one", () => {
    const timings: Array<string> = SENTENCES.flatMap((sentence: string) => {
      return sentence.match(/\d+ (?:minutes?|hours?)/g) || [];
    });

    expect(timings.length).toBeGreaterThan(0);
    expect(new Set(timings)).toEqual(new Set(["15 minutes"]));
  });

  test("never asks anyone to order a certificate", () => {
    const asksForAnOrder: RegExp = /order (?:a |free )?SSL/i;

    for (const sentence of SENTENCES) {
      expect([sentence, asksForAnOrder.test(sentence)]).toEqual([
        sentence,
        false,
      ]);
      expect([sentence, sentence.includes("Action Required")]).toEqual([
        sentence,
        false,
      ]);
    }
  });

  test("the record type is CNAME, and the dialog's test ids are distinct", () => {
    expect(CUSTOM_DOMAIN_RECORD_TYPE).toBe("CNAME");
    expect(new Set(Object.values(DNS_SETUP_TEST_IDS)).size).toBe(
      Object.values(DNS_SETUP_TEST_IDS).length,
    );
  });

  test("every sentence is an en.json key", () => {
    const english: Record<string, string> = readLocale("en");

    for (const sentence of SENTENCES) {
      expect([sentence, english[sentence]]).toEqual([sentence, sentence]);
    }
  });

  /*
   * 24 came with the status page flow; custom-domain-ssl-hardening added
   * the three Status sentences about a failure, the expired-certificate
   * intro of DNS Setup, and the failed order's sentence without a timing;
   * dashboards brought their card description and DNS Setup intro; an
   * installation without free certificates brought its Status sentence,
   * its folded header, its two DNS Setup sentences (before and after Check
   * now verifies the record) and both kinds' card descriptions.
   */
  /*
   * #6835 brought nine (Add Custom Domain's title, its field's line and the
   * word for who may add a project domain; DNS Setup's line over each
   * record, when it last looked, what happens next with two records, and
   * both kinds' intro for two records) and took two away (the Domain
   * dropdown's line and its link to Project Settings): 43. #7025 brought
   * one, Project Settings -> Domains' line over the TXT record it now
   * draws with DNS Setup's own component: 44. #12972 brought the Status
   * sentences of an uploaded certificate that expires soon and of one that
   * has expired: 46.
   */
  test("brings 46 sentences of its own", () => {
    expect(NEW_SENTENCES).toHaveLength(46);
  });

  test.each(OTHER_LOCALES)(
    "every sentence it brought is translated in %s, placeholders kept",
    (locale: string) => {
      const translations: Record<string, string> = readLocale(locale);

      for (const sentence of NEW_SENTENCES) {
        const translated: string | undefined = translations[sentence];

        expect([sentence, typeof translated]).toEqual([sentence, "string"]);
        expect([sentence, translated !== sentence]).toEqual([sentence, true]);

        for (const placeholder of sentence.match(/\{\{\w+\}\}/g) || []) {
          expect([sentence, translated!.includes(placeholder)]).toEqual([
            sentence,
            true,
          ]);
        }
      }
    },
  );
});

/*
 * What a kind of custom domain says in words of its own. The two kinds say
 * the same things about their own product - where the domain points, its
 * usual subdomain, how it is switched on - and nothing else differs.
 */
describe("each kind's own words", () => {
  test("both kinds say every one of them", () => {
    expect(Object.keys(DASHBOARD_CUSTOM_DOMAIN_COPY).sort()).toEqual(
      Object.keys(STATUS_PAGE_CUSTOM_DOMAIN_COPY).sort(),
    );
  });

  test.each(KIND_COPIES)(
    "the %s's sentences keep the placeholders the pages fill in",
    (_kind: string, copy: CustomDomainKindCopy) => {
      expect(copy.cardDescription).toContain("{{cnameRecord}}");
      expect(copy.cardDescriptionWithoutFreeCertificates).toContain(
        "{{cnameRecord}}",
      );
      expect(copy.dnsSetupIntro).toContain("{{domain}}");
      expect(copy.dnsSetupNotEnabled).toContain("{{variable}}");
    },
  );

  test("each names its own product, and its own Helm value", () => {
    expect(STATUS_PAGE_CUSTOM_DOMAIN_COPY.cardDescription).toContain(
      "this status page",
    );
    expect(DASHBOARD_CUSTOM_DOMAIN_COPY.cardDescription).toContain(
      "this dashboard",
    );
    expect(STATUS_PAGE_CUSTOM_DOMAIN_COPY.dnsSetupIntro).toContain(
      "your status page",
    );
    expect(DASHBOARD_CUSTOM_DOMAIN_COPY.dnsSetupIntro).toContain(
      "your dashboard",
    );
    expect(STATUS_PAGE_CUSTOM_DOMAIN_COPY.dnsSetupNotEnabled).toContain(
      "statusPage.cnameRecord",
    );
    expect(DASHBOARD_CUSTOM_DOMAIN_COPY.dnsSetupNotEnabled).toContain(
      "dashboard.cnameRecord",
    );
    expect(DASHBOARD_CUSTOM_DOMAIN_COPY.addressPlaceholder).toBe(
      "dashboard.example.com",
    );
    expect(STATUS_PAGE_CUSTOM_DOMAIN_COPY.addressPlaceholder).toBe(
      "status.example.com",
    );
    expect(STATUS_PAGE_CUSTOM_DOMAIN_COPY.dnsSetupIntroTwoRecords).toContain(
      "your status page",
    );
    expect(DASHBOARD_CUSTOM_DOMAIN_COPY.dnsSetupIntroTwoRecords).toContain(
      "your dashboard",
    );
    expect(DASHBOARD_CUSTOM_DOMAIN_COPY.reissueTitle).toBe(
      "Reissue SSL Certificate for this Dashboard",
    );
    expect(STATUS_PAGE_CUSTOM_DOMAIN_COPY.reissueTitle).toBe(
      "Reissue SSL Certificate for this Status Page",
    );
  });

  /*
   * The old dashboard page's words, which said the opposite of what now
   * happens: an order to place, a record that "will be provisioned in 1
   * hour", 30 minutes for an upload.
   */
  test("none of them is the old dashboard page's wording", () => {
    for (const sentence of SENTENCES) {
      for (const gone of [
        "Important: Please add a CNAME record",
        "Action Required",
        "provisioned in 1 hour",
        "allow 30 minutes",
        "Certificate Provisioned",
        "click Verify CNAME",
      ]) {
        expect([sentence, sentence.includes(gone)]).toEqual([sentence, false]);
      }
    }
  });
});

describe("the Custom Domains pages", () => {
  const table: string = readSource(TABLE);

  /*
   * One table for both, so the two pages cannot drift apart again: the
   * dashboard one kept Add CNAME and Order Free SSL after the status page
   * lost them.
   */
  test.each([
    ["status page", STATUS_PAGE_PAGE, "STATUS_PAGE_CUSTOM_DOMAINS"],
    ["dashboard", DASHBOARD_PAGE, "DASHBOARD_CUSTOM_DOMAINS"],
  ])(
    "the %s page is the shared table, for its own kind of domain",
    (_name: string, file: string, kind: string) => {
      const page: string = readSource(file);

      expect(page).toContain("<CustomDomainsTable");
      expect(page).toContain(`kind={${kind}}`);
      expect(page).not.toContain("<ModelTable");
      expect(page).not.toContain("ConfirmModal");
      expect(page).not.toContain("Order Free SSL");
      expect(page).not.toContain("Add CNAME");
      expect(page).not.toContain("verify-cname");
    },
  );

  test("has no Order Free SSL and no Add CNAME, and does not call order-ssl", () => {
    expect(table).not.toContain("Order Free SSL");
    expect(table).not.toContain("Add CNAME");
    expect(table).not.toContain("Verify CNAME");
    expect(table).not.toContain("order-ssl");
  });

  test("keeps Reissue SSL", () => {
    expect(table).toContain('title: "Reissue SSL"');
    expect(table).toContain("reissue-ssl");
  });

  test("adds a domain on one page: no form steps", () => {
    expect(table).not.toContain("formSteps");
    expect(table).not.toContain("stepId");
  });

  /*
   * Add Custom Domain is a dialog of its own: the address people will open,
   * and the project's domain verified in place when it is not yet. The
   * table's create form - a subdomain and a list of verified domains only -
   * is gone.
   */
  test("adds a domain with a dialog of its own, not the table's create form", () => {
    expect(table).toContain("onCreateClick");
    expect(table).toContain("<AddCustomDomainModal");
    expect(table).not.toMatch(/query: \{ isVerified: true, \}/);
    expect(table).not.toContain("onBeforeCreate");
  });

  test("opens DNS Setup on a domain that was just added", () => {
    expect(table).toContain("onAdded");
    expect(table).toContain("openDnsSetupForNewDomain");
    expect(table).toContain("CustomDomainDnsSetupModal");
  });

  test("reads each domain's certificate whenever the table loads its rows", () => {
    expect(table).toContain("onFetchSuccess");
    expect(table).toContain("/certificates/");
    expect(table).toContain("CustomDomainStatus");
    expect(table).toContain("isCustomDomainDnsSetupAvailable");
  });

  /*
   * Regression: "CNAME Valid" and "SSL Provisioned" were written with an
   * empty field ({}), so the filter had no column to filter on.
   */
  test("every filter filters a column", () => {
    expect(table).not.toMatch(/field: \{\s*\}/);
    expect(table).toContain(
      'field: { isCnameVerified: true, }, title: "CNAME Valid"',
    );
    expect(table).toContain(
      'field: { isSslProvisioned: true, }, title: "SSL Provisioned"',
    );
  });

  /*
   * check-dns answers every record it looked up, found or not, where
   * verify-cname refuses a record that is not found; check-txt verifies the
   * project's domain while it waits for its TXT record.
   */
  test("the dialog asks check-dns, and check-txt while the project's domain waits", () => {
    const dialog: string = readSource(DIALOG);

    expect(dialog).toContain("/check-dns/");
    expect(dialog).toContain("/domain/check-txt/");
    expect(dialog).not.toContain("/verify-cname/");
    expect(dialog).not.toContain("order-ssl");
  });

  /*
   * Each kind keeps the table names it always had, so saved filters and
   * column preferences survive, and points at its own CNAME record.
   */
  test("each kind keeps its table's names and its own CNAME record", () => {
    const kinds: string = readSource(KINDS);

    expect(kinds).toMatch(
      /STATUS_PAGE_CUSTOM_DOMAINS: CustomDomainKind = \{ modelType: StatusPageDomain, parentColumn: "statusPageId", tableId: "domains-table", tableName: "Status Page > Domains", userPreferencesKey: "status-page-domains-table", saveFilterTableId: "status-page-domains-table", getCnameRecord: \(\): string => \{ return StatusPageCNameRecord; \}, cnameRecordVariable: "STATUS_PAGE_CNAME_RECORD", copy: STATUS_PAGE_CUSTOM_DOMAIN_COPY, docsPath: "\/docs\/status-pages\/branding-and-domains#custom-domains", guideDocsPath: "\/docs\/guides\/status-page#add-your-domain", \}/,
    );
    expect(kinds).toMatch(
      /DASHBOARD_CUSTOM_DOMAINS: CustomDomainKind = \{ modelType: DashboardDomain, parentColumn: "dashboardId", tableId: "dashboard-domains-table", tableName: "Dashboard > Domains", userPreferencesKey: "dashboard-domains-table", saveFilterTableId: "dashboard-domains-table", getCnameRecord: \(\): string => \{ return DashboardCNameRecord; \}, cnameRecordVariable: "DASHBOARD_CNAME_RECORD", copy: DASHBOARD_CUSTOM_DOMAIN_COPY, docsPath: "\/docs\/dashboards\/sharing#custom-domains", \}/,
    );
  });
});

/*
 * Each kind's list opens the docs section that explains it (#6822): View
 * Documentation, from the kind's own docsPath, which DocsLinksResolve holds
 * to a heading that exists.
 */
describe("the Custom Domains list's View Documentation", () => {
  test("opens each kind's own docs section, from the kind", () => {
    const kinds: string = readSource(KINDS);

    for (const docsPath of [
      "/docs/status-pages/branding-and-domains#custom-domains",
      "/docs/dashboards/sharing#custom-domains",
      "/docs/forms/sharing-and-security#custom-domains",
    ]) {
      expect(kinds).toContain(`docsPath: "${docsPath}"`);
    }
    expect(kinds.match(/docsPath: "/g)).toHaveLength(3);
    expect(readSource(TABLE)).toContain(
      "documentationLink={Route.fromString(kind.docsPath)}",
    );
  });
});

/*
 * An installation without a Let's Encrypt account key - a self-hosted one
 * that ends TLS at its own proxy - issues no free certificate. A verified
 * domain there used to read "Issuing a free certificate, usually within 15
 * minutes." for ever, and offer DNS Setup for an order that could never be
 * placed; the server meanwhile links to it already (getUsableCustomDomain,
 * rule 3). It is verified, served with the installation's own HTTPS or a
 * certificate its owner uploads, and nothing promises a free one.
 */
describe("an installation that issues no free certificates", () => {
  const WITHOUT: CustomDomainInstallation = {
    issuesFreeCertificates: false,
    protocol: Protocol.HTTPS,
  };

  test("is not what an installation is taken to be until it says so", () => {
    expect(FREE_CERTIFICATE_INSTALLATION).toEqual({
      issuesFreeCertificates: true,
      protocol: Protocol.HTTPS,
    });
    expect(getCustomDomainState({ isCnameVerified: true })).toBe(
      CustomDomainState.IssuingCertificate,
    );
  });

  test.each([
    [
      "not verified yet: still waiting for DNS",
      { isCnameVerified: false },
      CustomDomainState.WaitingForDns,
    ],
    [
      "verified, on an uploaded certificate: as anywhere",
      { isCnameVerified: true, isCustomCertificate: true },
      CustomDomainState.UsesUploadedCertificate,
    ],
    [
      "verified: no certificate to wait for",
      { isCnameVerified: true },
      CustomDomainState.VerifiedWithoutFreeCertificate,
    ],
    [
      "verified, marked ordered and served long ago: the same",
      { isCnameVerified: true, isSslOrdered: true, isSslProvisioned: true },
      CustomDomainState.VerifiedWithoutFreeCertificate,
    ],
  ])("%s", (_name: string, domain: CustomDomainStateInput, state: string) => {
    expect(getCustomDomainState(domain, undefined, undefined, WITHOUT)).toBe(
      state,
    );
  });

  test("a failed order the server recorded is not shown as a failure there", () => {
    expect(
      getCustomDomainState(
        { isCnameVerified: true },
        {
          domainId: "domain-id",
          lastOrderError:
            "No lets encrypt account key found in environment variables. Please add one.",
        },
        undefined,
        WITHOUT,
      ),
    ).toBe(CustomDomainState.VerifiedWithoutFreeCertificate);
  });

  test.each([
    ["not verified: the record to add", { isCnameVerified: false }, true],
    ["verified: nothing left to set up", { isCnameVerified: true }, false],
    [
      "verified, on an uploaded certificate",
      { isCnameVerified: true, isCustomCertificate: true },
      false,
    ],
  ])(
    "DNS Setup when %s",
    (_name: string, domain: CustomDomainStateInput, offered: boolean) => {
      expect(
        isCustomDomainDnsSetupAvailable(domain, undefined, undefined, WITHOUT),
      ).toBe(offered);
    },
  );

  test("its sentences promise no free certificate", () => {
    const sentences: Array<string> = [
      CUSTOM_DOMAIN_STATUS[CustomDomainState.VerifiedWithoutFreeCertificate],
      CustomDomainCopy.advancedSummaryWithoutFreeCertificate,
      CustomDomainCopy.dnsSetupWhatHappensNextWithoutFreeCertificate,
      STATUS_PAGE_CUSTOM_DOMAIN_COPY.cardDescriptionWithoutFreeCertificates,
      DASHBOARD_CUSTOM_DOMAIN_COPY.cardDescriptionWithoutFreeCertificates,
    ];

    for (const sentence of [
      ...sentences,
      CustomDomainCopy.dnsSetupVerifiedWithoutFreeCertificate,
    ]) {
      expect([sentence, sentence.includes("we issue")]).toEqual([
        sentence,
        false,
      ]);
      expect([sentence, sentence.includes("renew")]).toEqual([sentence, false]);
    }

    /*
     * The Status cell says where the domain is, beside "Uses your uploaded
     * certificate."; DNS Setup, once Check now has verified it, says why
     * and what to do instead - under "Your CNAME record is verified.", so
     * without a second "Verified.".
     */
    expect(
      CUSTOM_DOMAIN_STATUS[CustomDomainState.VerifiedWithoutFreeCertificate],
    ).toBe("Verified. Uses your own proxy's HTTPS.");
    expect(CustomDomainCopy.dnsSetupVerifiedWithoutFreeCertificate).toBe(
      "This installation issues no free certificates: serve HTTPS for this domain at your own proxy, or upload a certificate.",
    );
    expect(CustomDomainCopy.dnsSetupVerifiedWithoutFreeCertificate).toContain(
      "upload a certificate",
    );
    expect(
      CustomDomainCopy.dnsSetupVerifiedWithoutFreeCertificate,
    ).not.toContain("Verified");
  });

  test("each kind's card says where its domains point, and no more", () => {
    expect(
      STATUS_PAGE_CUSTOM_DOMAIN_COPY.cardDescriptionWithoutFreeCertificates,
    ).toBe(
      "Serve this status page on your own domain. Point each domain's CNAME record to {{cnameRecord}}.",
    );
    expect(
      DASHBOARD_CUSTOM_DOMAIN_COPY.cardDescriptionWithoutFreeCertificates,
    ).toBe(
      "Serve this dashboard on your own domain. Point each domain's CNAME record to {{cnameRecord}}.",
    );
  });
});

describe("the pages ask the installation", () => {
  test.each([
    ["the table", TABLE],
    ["DNS Setup", DIALOG],
    ["the Status cell", path.join(COMPONENT_DIR, "CustomDomainStatus.tsx")],
    ["the Domain cell", path.join(COMPONENT_DIR, "CustomDomainName.tsx")],
    ["the list of addresses", path.join(COMPONENT_DIR, "PublicAddresses.tsx")],
  ])("%s reads getCustomDomainInstallation", (_name: string, file: string) => {
    expect(readSource(file)).toContain("getCustomDomainInstallation()");
  });

  test("which reads the installation's flag and protocol from its config", () => {
    const kinds: string = readSource(KINDS);

    expect(kinds).toContain(
      "issuesFreeCertificates: CUSTOM_DOMAIN_FREE_CERTIFICATES",
    );
    expect(kinds).toContain("protocol: HTTP_PROTOCOL");
  });

  // The certificate options fold under Add Custom Domain (AddCustomDomainModal).
  test("the table's card and Add Custom Domain's folded header change their words with it", () => {
    const table: string = readSource(TABLE);
    const add: string = readSource(
      path.join(path.dirname(TABLE), "AddCustomDomainModal.tsx"),
    );

    expect(table).toContain("kind.copy.cardDescriptionWithoutFreeCertificates");
    expect(add).toContain(
      "CustomDomainCopy.advancedSummaryWithoutFreeCertificate",
    );
  });

  test("DNS Setup's verified sentence is its own, not the Status cell's", () => {
    const dialog: string = readSource(DIALOG);

    expect(dialog).toContain(
      "CustomDomainCopy.dnsSetupVerifiedWithoutFreeCertificate",
    );
    expect(dialog).not.toContain("CUSTOM_DOMAIN_STATUS");
  });
});
