import { RetiredClaim, RetiredEditionClaims } from "../Utils/Claims";
import { getPageSEO } from "../Utils/PageSEO";
import ProductCompare, {
  CapabilityScorecardItem,
  Category,
  CompareCardSummary,
  CompareIndexGroup,
  FAQ,
  Item,
  KeyDifference,
  PricingTier,
  Product,
  UseCaseComparison,
  WorkflowScenario,
  getCompareIndexGroups,
  getProductCompareSlugs,
  getRelatedComparisons,
} from "../Utils/ProductCompare";
import { getProductComparePageLocals } from "../Utils/ProductComparePage";
import ejs from "ejs";
import path from "path";

/*
 * The /compare/<competitor> pages are sales-critical, SEO-indexed landing
 * pages, and their content is served three ways: the rendered HTML page, the
 * `/compare/<slug>.md` markdown variant, and the llms.txt catalogue. All three
 * read from this single ProductCompare table, so a malformed entry ships a
 * broken buyer-facing page everywhere at once. These tests pin the invariants
 * every entry must hold rather than asserting specific marketing copy, which is
 * expected to change.
 */

const slugs: Array<string> = getProductCompareSlugs();

describe("ProductCompare slugs", () => {
  test("there is at least one comparison page", () => {
    expect(slugs.length).toBeGreaterThan(0);
  });

  test("slugs are URL-safe — they become /compare/<slug> paths", () => {
    /*
     * Lowercase alphanumerics with interior hyphens or dots (brand slugs like
     * "incident.io" and "statuspage.io" carry a dot). Anything else — a slash,
     * a space, an uppercase letter — would produce a broken or ambiguous URL.
     */
    const urlSafe: RegExp = /^[a-z0-9]+(?:[.-][a-z0-9]+)*$/;
    for (const slug of slugs) {
      expect(slug).toMatch(urlSafe);
    }
  });

  test("no slug ends in .md — that would collide with the markdown route", () => {
    /*
     * The `/compare/<slug>.md` variant is served by a `\.md$` route that strips
     * the suffix; a slug literally ending in .md would be unreachable as a page.
     */
    for (const slug of slugs) {
      expect(slug.endsWith(".md")).toBe(false);
    }
  });

  test("slugs are unique", () => {
    expect(new Set(slugs).size).toBe(slugs.length);
  });

  test("the flagship comparison pages are present", () => {
    /*
     * These are the highest-traffic competitor terms; losing one silently
     * would drop a page buyers actively search for.
     */
    expect(slugs).toEqual(expect.arrayContaining(["pagerduty", "datadog"]));
  });
});

describe("ProductCompare lookup", () => {
  test("every slug resolves to a product", () => {
    for (const slug of slugs) {
      expect(ProductCompare(slug)).toBeDefined();
    }
  });

  test("an unknown slug resolves to undefined, not a throw", () => {
    expect(ProductCompare("does-not-exist")).toBeUndefined();
  });

  test("inherited object keys do not resolve as products", () => {
    /*
     * The lookup uses hasOwnProperty so prototype keys cannot leak a bogus,
     * half-populated object into a rendered page.
     */
    expect(ProductCompare("constructor")).toBeUndefined();
    expect(ProductCompare("toString")).toBeUndefined();
    expect(ProductCompare("__proto__")).toBeUndefined();
  });
});

describe("Every product is fully populated", () => {
  const requiredText: Array<keyof Product> = [
    "productName",
    "tagline",
    "heroHeadline",
    "competitorArchetype",
    "verdictSummary",
    "description",
    "descriptionLine2",
    "productDescription",
    "oneUptimeDescription",
    "competitorFocus",
    "oneuptimeFocus",
  ];

  test.each(slugs)("%s has all required prose fields", (slug: string) => {
    const product: Product = ProductCompare(slug);
    for (const field of requiredText) {
      const value: unknown = product[field];
      expect(typeof value).toBe("string");
      expect((value as string).trim().length).toBeGreaterThan(0);
    }
  });

  test.each(slugs)(
    "%s has at least one comparison category, each with items",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      expect(Array.isArray(product.items)).toBe(true);
      expect(product.items.length).toBeGreaterThan(0);

      for (const category of product.items as Array<Category>) {
        expect(category.name.trim().length).toBeGreaterThan(0);
        expect(category.data.length).toBeGreaterThan(0);

        for (const item of category.data as Array<Item>) {
          expect(item.title.trim().length).toBeGreaterThan(0);
          /*
           * Both feature cells must be strings — the markdown renderer treats
           * "tick" as a checkmark and "" as "not available", so undefined
           * would render the literal word "undefined" in the table.
           */
          expect(typeof item.productColumn).toBe("string");
          expect(typeof item.oneuptimeColumn).toBe("string");
        }
      }
    },
  );

  test.each(slugs)(
    "%s FAQ entries all have a question and an answer",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      // FAQ is required on the interface; guard the shape regardless.
      expect(Array.isArray(product.faq)).toBe(true);
      for (const entry of product.faq as Array<FAQ>) {
        expect(entry.question.trim().length).toBeGreaterThan(0);
        expect(entry.answer.trim().length).toBeGreaterThan(0);
      }
    },
  );

  test.each(slugs)(
    "%s has rich value-first scorecard, strengths, workflow scenarios, and migration benefits",
    (slug: string) => {
      const product: Product = ProductCompare(slug);

      expect(Array.isArray(product.cardHighlights)).toBe(true);
      expect(product.cardHighlights!.length).toBeGreaterThanOrEqual(2);
      for (const highlight of product.cardHighlights!) {
        expect(highlight.trim().length).toBeGreaterThan(0);
      }

      expect(Array.isArray(product.scorecard)).toBe(true);
      expect(product.scorecard!.length).toBe(6);
      for (const pillar of product.scorecard as Array<CapabilityScorecardItem>) {
        expect(pillar.pillar.trim().length).toBeGreaterThan(0);
        expect(["core", "partial", "addon", "missing"]).toContain(
          pillar.competitorStatus,
        );
        expect(pillar.competitorLabel.trim().length).toBeGreaterThan(0);
        expect(pillar.oneuptimeLabel.trim().length).toBeGreaterThan(0);
      }

      expect(Array.isArray(product.competitorLimitations)).toBe(true);
      expect(product.competitorLimitations!.length).toBeGreaterThanOrEqual(3);

      expect(Array.isArray(product.oneuptimeAdvantages)).toBe(true);
      expect(product.oneuptimeAdvantages!.length).toBeGreaterThanOrEqual(3);

      expect(Array.isArray(product.workflowScenarios)).toBe(true);
      expect(product.workflowScenarios!.length).toBeGreaterThanOrEqual(3);
      for (const scenario of product.workflowScenarios as Array<WorkflowScenario>) {
        expect(scenario.tag.trim().length).toBeGreaterThan(0);
        expect(scenario.scenario.trim().length).toBeGreaterThan(0);
        expect(scenario.competitorExperience.trim().length).toBeGreaterThan(0);
        expect(scenario.competitorOutcome.trim().length).toBeGreaterThan(0);
        expect(scenario.oneuptimeExperience.trim().length).toBeGreaterThan(0);
        expect(scenario.oneuptimeOutcome.trim().length).toBeGreaterThan(0);
      }

      expect(Array.isArray(product.migrationBenefits)).toBe(true);
      expect(product.migrationBenefits!.length).toBeGreaterThanOrEqual(4);
    },
  );

  test.each(slugs)(
    "%s focuses on product value rather than stale competitor dollar pricing",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      const dollarPattern: RegExp = /\$\d+/;
      const allCopy: Array<string> = [
        product.tagline,
        product.heroHeadline || "",
        product.verdictSummary || "",
        product.description,
        product.descriptionLine2,
        product.productDescription,
        product.oneUptimeDescription,
        product.competitorFocus,
        product.oneuptimeFocus,
        ...(product.cardHighlights || []),
        ...(product.competitorLimitations || []),
        ...(product.oneuptimeAdvantages || []),
        ...(product.migrationBenefits || []),
        ...(product.scorecard || []).flatMap(
          (item: CapabilityScorecardItem) => {
            return [item.competitorLabel, item.oneuptimeLabel];
          },
        ),
        ...(product.workflowScenarios || []).flatMap(
          (scenario: WorkflowScenario) => {
            return [
              scenario.tag,
              scenario.scenario,
              scenario.competitorExperience,
              scenario.competitorOutcome,
              scenario.oneuptimeExperience,
              scenario.oneuptimeOutcome,
            ];
          },
        ),
        ...product.keyDifferences.flatMap((diff: KeyDifference) => {
          return [diff.title, diff.description];
        }),
        ...product.items.flatMap((category: Category) => {
          return category.data.flatMap((item: Item) => {
            return [
              item.title,
              item.description || "",
              item.productColumn,
              item.oneuptimeColumn,
            ];
          });
        }),
        ...product.faq.flatMap((entry: FAQ) => {
          return [entry.question, entry.answer];
        }),
      ];

      for (const text of allCopy) {
        expect(text).not.toMatch(dollarPattern);
      }
    },
  );

  test.each(slugs)(
    "%s optional pricing tiers are well-formed when present",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      if (!product.competitorPricingTiers) {
        return;
      }
      for (const tier of product.competitorPricingTiers as Array<PricingTier>) {
        expect(tier.name.trim().length).toBeGreaterThan(0);
        expect(typeof tier.price).toBe("string");
        expect(Array.isArray(tier.features)).toBe(true);
        expect(Array.isArray(tier.limitations)).toBe(true);
      }
    },
  );
});

// Single sign-on as copy names it.
const SINGLE_SIGN_ON_WORDING: RegExp =
  /\bSSO\b|single sign-on|\bSAML\b|\bOIDC\b|OpenID Connect/i;

const FULLY_OPEN_SOURCE_CLAIM: RegExp = /OneUptime is fully open[- ]source/i;

const WHOLE_PLATFORM_FREE_CLAIM: RegExp =
  /self-host the (?:entire|whole) (?:Apache|OneUptime|platform)|(?:entire|whole) platform self-hosts/i;

describe("Comparison copy matches the Community / Enterprise Edition split", () => {
  /*
   * OneUptime is open-core: SCIM, audit logs, team compliance and the instance
   * health dashboards live in the separately licensed ee/ directory, while
   * SAML and OIDC single sign-on are part of the Apache 2.0 Community Edition
   * (on OneUptime Cloud, SSO is on the Scale plan). The SigNoz page used to
   * contrast "OneUptime is fully Apache 2.0 across the platform" with
   * SigNoz's open-core ee module, which now describes OneUptime as well.
   */
  const signoz: Product = ProductCompare("signoz");

  const findSignozRow: (title: string) => Item | undefined = (
    title: string,
  ): Item | undefined => {
    for (const category of signoz.items as Array<Category>) {
      const row: Item | undefined = category.data.find((item: Item) => {
        return item.title === title;
      });

      if (row) {
        return row;
      }
    }

    return undefined;
  };

  test("the SigNoz license row describes OneUptime as open-core too", () => {
    const row: Item | undefined = findSignozRow("Open Source License");

    expect(row).toBeDefined();
    expect(row!.productColumn).toBe("Open-core (ee module)");
    expect(row!.oneuptimeColumn).toContain("Open-core");
    expect(row!.oneuptimeColumn).toContain("Apache 2.0");
  });

  test("the SigNoz SSO row puts OneUptime single sign-on in the Community Edition, and on the Scale plan on Cloud", () => {
    const row: Item | undefined = findSignozRow("SSO/SAML");

    expect(row).toBeDefined();
    expect(row!.productColumn).toBe("Enterprise only");
    expect(row!.oneuptimeColumn).toBe("Community Edition; Scale plan on Cloud");
    expect(row!.oneuptimeColumn).not.toContain("Enterprise Edition");
  });

  test("the SigNoz FAQ names single sign-on with the Community Edition, and SCIM and audit logs as what the enterprise module adds", () => {
    const answer: string = signoz.faq.find((faq: FAQ) => {
      return faq.question === "Is SigNoz really open source like OneUptime?";
    })!.answer;
    const [communityPart, enterprisePart] = answer.split(
      "its enterprise module adds",
    ) as [string, string];

    expect(communityPart).toContain("Apache 2.0 Community Edition");
    expect(communityPart).toContain("SAML and OIDC single sign-on");
    expect(enterprisePart).toContain(
      "SCIM, audit logs, and instance administration",
    );
    expect(enterprisePart).not.toMatch(SINGLE_SIGN_ON_WORDING);
  });

  test.each([
    ["pagerduty", "Is OneUptime enterprise-ready?"],
    [
      "elastic",
      "Does OneUptime meet enterprise security and compliance needs?",
    ],
  ])(
    "the %s enterprise FAQ puts single sign-on in the Apache 2.0 platform, and only audit logs in the Enterprise Edition",
    (slug: string, question: string) => {
      const answer: string = ProductCompare(slug).faq.find((faq: FAQ) => {
        return faq.question === question;
      })!.answer;

      expect(answer).toContain("SAML and OIDC single sign-on included");
      expect(answer).toMatch(
        /audit logs (?:need|are part of) the Enterprise Edition/,
      );
      expect(answer).not.toMatch(
        /SSO\/SAML and audit logs (?:need|are part of) the Enterprise Edition/,
      );
    },
  );

  test("the SigNoz page no longer sells OneUptime as a single permissive license", () => {
    const text: string = [
      ...signoz.keyDifferences.map((difference: KeyDifference) => {
        return `${difference.title} ${difference.description}`;
      }),
      ...signoz.faq.map((faq: FAQ) => {
        return faq.answer;
      }),
      ...(signoz.migrationBenefits || []),
    ].join(" ");

    expect(text).not.toMatch(/fully apache/i);
    expect(text).not.toMatch(/single permissive license/i);
    expect(text).not.toMatch(/stay fully open source/i);
    expect(text).toContain("both follow an open-core model");
  });

  test.each(slugs)(
    "%s does not say OneUptime is fully open source or free to self-host in full",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      const oneUptimeCopy: string = [
        product.oneUptimeDescription,
        product.description,
        product.descriptionLine2,
        ...(product.migrationBenefits || []),
        ...product.keyDifferences.map((difference: KeyDifference) => {
          return difference.description;
        }),
        ...product.faq.map((faq: FAQ) => {
          return faq.answer;
        }),
      ].join(" ");

      expect(oneUptimeCopy).not.toMatch(FULLY_OPEN_SOURCE_CLAIM);
      expect(oneUptimeCopy).not.toMatch(WHOLE_PLATFORM_FREE_CLAIM);
    },
  );
});

/*
 * What a comparison page says about OneUptime, as it renders. A comparison
 * row shows its title over its description, so the two are joined with ": "
 * (the shape Utils/Claims.ts expects for a row): "Free to self-host" over "Run
 * the full platform on your own infrastructure" is one claim, and neither line
 * says it alone. Rows OneUptime does not tick, and the competitor-only fields
 * (productDescription, competitorFocus, pricing tiers, hidden costs, the
 * competitor side of a use case), are left out.
 */
type OneUptimeCopyFunction = (product: Product) => Array<string>;

const oneUptimeCopyOf: OneUptimeCopyFunction = (
  product: Product,
): Array<string> => {
  const rows: Array<string> = product.items.flatMap((category: Category) => {
    return category.data
      .filter((item: Item) => {
        return item.oneuptimeColumn.trim().length > 0;
      })
      .map((item: Item) => {
        return `${item.title}: ${item.description}`;
      });
  });

  return [
    product.tagline,
    product.heroHeadline || "",
    product.verdictSummary || "",
    product.oneuptimeFocus,
    product.oneUptimeDescription,
    product.description,
    product.descriptionLine2,
    ...(product.cardHighlights || []),
    ...(product.oneuptimeAdvantages || []),
    ...(product.migrationBenefits || []),
    ...(product.scorecard || []).map((item: CapabilityScorecardItem) => {
      return `${item.pillar}: ${item.oneuptimeLabel}`;
    }),
    ...(product.workflowScenarios || []).map((scenario: WorkflowScenario) => {
      return `${scenario.oneuptimeExperience} ${scenario.oneuptimeOutcome}`;
    }),
    ...product.keyDifferences.map((difference: KeyDifference) => {
      return `${difference.title}: ${difference.description}`;
    }),
    ...product.faq.map((faq: FAQ) => {
      return faq.answer;
    }),
    ...(product.useCases || []).map((useCase: UseCaseComparison) => {
      return `${useCase.oneuptimeSolution}: ${useCase.oneuptimeCost}`;
    }),
    ...rows,
  ];
};

type RetiredEditionLanguageFunction = (copy: Array<string>) => Array<string>;

const retiredEditionLanguageIn: RetiredEditionLanguageFunction = (
  copy: Array<string>,
): Array<string> => {
  const found: Array<string> = [];

  for (const text of copy) {
    for (const retired of RetiredEditionClaims) {
      if (retired.pattern.test(text)) {
        found.push(`"${retired.example}" (${retired.replacement}) in: ${text}`);
      }
    }
  }

  return found;
};

describe("Comparison pages, as rendered, use no retired edition language", () => {
  test.each(slugs)("%s", (slug: string) => {
    const copy: Array<string> = oneUptimeCopyOf(ProductCompare(slug));

    // The page has to carry copy for the scan to prove anything.
    expect(copy.length).toBeGreaterThan(5);
    expect(retiredEditionLanguageIn(copy)).toEqual([]);
  });

  test("a row whose title and description only together overclaim is caught", () => {
    const planted: Product = {
      ...ProductCompare(slugs[0]!),
      items: [
        {
          name: "Platform & Pricing",
          data: [
            {
              title: "Free to self-host",
              description: "Run the full platform on your own infrastructure.",
              productColumn: "",
              oneuptimeColumn: "tick",
            },
          ],
        },
      ],
    };

    expect(retiredEditionLanguageIn(oneUptimeCopyOf(planted))).toHaveLength(1);

    // Neither line overclaims on its own, which is why the rows are joined.
    for (const line of [
      "Free to self-host",
      "Run the full platform on your own infrastructure.",
    ]) {
      expect(
        RetiredEditionClaims.some((retired: RetiredClaim) => {
          return retired.pattern.test(line);
        }),
      ).toBe(false);
    }
  });

  test("a row OneUptime does not tick is not read as a claim about OneUptime", () => {
    const planted: Product = {
      ...ProductCompare(slugs[0]!),
      items: [
        {
          name: "Platform & Pricing",
          data: [
            {
              title: "Free to self-host",
              description: "Run the full platform on your own infrastructure.",
              productColumn: "tick",
              oneuptimeColumn: "",
            },
          ],
        },
      ],
    };

    expect(retiredEditionLanguageIn(oneUptimeCopyOf(planted))).toEqual([]);
  });

  test("a FAQ that files OneUptime single sign-on under the Enterprise Edition is caught, and the accurate answer passes", () => {
    const withAnswer: (answer: string) => Product = (
      answer: string,
    ): Product => {
      return {
        ...ProductCompare(slugs[0]!),
        faq: [{ question: "Is OneUptime enterprise-ready?", answer }],
      };
    };

    const found: Array<string> = retiredEditionLanguageIn(
      oneUptimeCopyOf(
        withAnswer(
          "Yes. The Apache 2.0 Community Edition can be self-hosted; self-hosted SSO/SAML and audit logs need the Enterprise Edition and an Enterprise license.",
        ),
      ),
    );

    expect(found).toHaveLength(1);
    expect(found[0]).toContain(
      "SAML and OIDC single sign-on are part of the Apache 2.0 Community Edition",
    );
    expect(
      retiredEditionLanguageIn(
        oneUptimeCopyOf(
          withAnswer(
            "Yes. The Apache 2.0 Community Edition, SAML and OIDC single sign-on included, can be self-hosted; self-hosted audit logs need the Enterprise Edition and an Enterprise license.",
          ),
        ),
      ),
    ).toEqual([]);
  });

  test("the accurate Community Edition row passes", () => {
    const planted: Product = {
      ...ProductCompare(slugs[0]!),
      items: [
        {
          name: "Platform & Pricing",
          data: [
            {
              title: "Free to self-host",
              description:
                "Run the Apache 2.0 Community Edition on your own infrastructure.",
              productColumn: "",
              oneuptimeColumn: "tick",
            },
          ],
        },
      ],
    };

    expect(retiredEditionLanguageIn(oneUptimeCopyOf(planted))).toEqual([]);
  });
});

/*
 * Paid plans are priced per user per month (Utils/Pricing.ts), and a seat is
 * each unique team member in the project. Comparison copy used to tell buyers
 * the opposite - "no per-seat fees", "$0 per user", "seats included",
 * "unlimited users" - and to price Growth as a flat ~$99/mo tier. Saying
 * on-call is included rather than a paid add-on, or that there is no cap on
 * team members, is still fine.
 */
const NO_SEAT_PRICING_CLAIM: RegExp =
  /\bno (?:extra |additional )?per[- ](?:seat|user|responder|person)\b|\bwithout per[- ](?:seat|user)\b|\bnot per[- ]seat\b|\bseats? included\b|\$0 per user|\bunlimited (?:users|user seats|team members|team seats|teammates|responders)\b|\bdoes not charge per user\b|\bnot seats\b|\binstead of per[- ](?:user|seat)\b|\bwithout (?:cost scaling|growing the bill)\b|\bfree to add\b|\bnever inflates\b/i;

const FLAT_GROWTH_PRICE_CLAIM: RegExp =
  /\bGrowth\b[^."]{0,40}\$99\b|\$99\b[^."]{0,20}\bGrowth\b/i;

type SeatPricingDenialsFunction = (copy: Array<string>) => Array<string>;

const seatPricingDenialsIn: SeatPricingDenialsFunction = (
  copy: Array<string>,
): Array<string> => {
  return copy.filter((text: string) => {
    return (
      NO_SEAT_PRICING_CLAIM.test(text) || FLAT_GROWTH_PRICE_CLAIM.test(text)
    );
  });
};

describe("Comparison pages do not deny per-user pricing", () => {
  test.each(slugs)(
    "%s does not say OneUptime has no per-seat pricing",
    (slug: string) => {
      expect(
        seatPricingDenialsIn(oneUptimeCopyOf(ProductCompare(slug))),
      ).toEqual([]);
    },
  );

  test.each([
    "Add team members without cost scaling",
    "OneUptime charges a flat $1 per active monitor with no per-seat fees",
    "About $50/mo for 50 active monitors, seats included",
    "~$600 / year for 50 monitors, $0 per user",
    "OneUptime with unlimited users and monitoring included",
    "No. OneUptime pricing is based on usage, not seats.",
    "Predictable Growth tier around $99/mo, status pages included",
  ])("the retired wording is caught: %s", (text: string) => {
    expect(seatPricingDenialsIn([text])).toEqual([text]);
  });

  test.each([
    "Built-in on-call rotations and escalations included, not a separate paid add-on",
    "Paid plans from $22 per user per month, with no cap on team members",
    "Status pages with unlimited subscribers included, not a seat-based add-on",
  ])("accurate wording passes: %s", (text: string) => {
    expect(seatPricingDenialsIn([text])).toEqual([]);
  });
});

describe("Compare index grouping and related comparisons", () => {
  test("getCompareIndexGroups covers every comparison slug exactly once", () => {
    const groups: Array<CompareIndexGroup> = getCompareIndexGroups(slugs);
    expect(groups.length).toBeGreaterThanOrEqual(4);

    const groupedSlugs: Array<string> = groups.flatMap(
      (group: CompareIndexGroup) => {
        expect(group.title.trim().length).toBeGreaterThan(0);
        expect(group.subtitle.trim().length).toBeGreaterThan(0);
        expect(group.items.length).toBeGreaterThan(0);
        return group.items.map((card: CompareCardSummary) => {
          expect(card.productName.trim().length).toBeGreaterThan(0);
          expect(card.tagline.trim().length).toBeGreaterThan(0);
          expect(card.mark).toBeDefined();
          return card.slug;
        });
      },
    );

    expect(new Set(groupedSlugs).size).toBe(slugs.length);
    expect(new Set(groupedSlugs)).toEqual(new Set(slugs));
  });

  test.each(slugs)(
    "getRelatedComparisons(%s) returns distinct peer slugs excluding itself",
    (slug: string) => {
      const related: Array<CompareCardSummary> = getRelatedComparisons(slug, 4);
      expect(related.length).toBe(4);
      const relatedSlugs: Array<string> = related.map(
        (card: CompareCardSummary) => {
          return card.slug;
        },
      );
      expect(relatedSlugs).not.toContain(slug);
      expect(new Set(relatedSlugs).size).toBe(relatedSlugs.length);
      for (const relatedSlug of relatedSlugs) {
        expect(slugs).toContain(relatedSlug);
      }
    },
  );
});

describe("Rendered comparison templates", () => {
  const viewsRoot: string = path.join(__dirname, "..", "Views");

  test("compare-index.ejs renders search, category filters, all competitor cards, and product preview", async () => {
    const html: string = await ejs.renderFile(
      path.join(viewsRoot, "compare-index.ejs"),
      {
        support: false,
        enableGoogleTagManager: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        requestDemoCta: false,
        compareGroups: getCompareIndexGroups(slugs),
        compareCount: slugs.length,
        seo: {
          ...getPageSEO("/compare"),
          fullCanonicalUrl: "https://oneuptime.com/compare",
        },
      },
    );

    expect(html).toContain('id="stack-consolidator"');
    expect(html).toContain('data-stack-tool="pagerduty"');
    expect(html).toContain('id="compare-bento-title"');
    expect(html).toContain('id="compare-search"');
    expect(html).toContain("data-filter-group");
    expect(html).toContain("Inside OneUptime");
    expect(html).toContain("Sign up free — no credit card");
    for (const slug of slugs) {
      expect(html).toContain(`href="/compare/${slug}"`);
    }
  });

  test("product-compare.ejs renders hero stage, sticky switcher, stack consolidation, 5-stage live tour, AI workbench, scenario theatre, matrix summary and search, the import, platform explorer, and zero pricing grids", async () => {
    const html: string = await ejs.renderFile(
      path.join(viewsRoot, "product-compare.ejs"),
      {
        support: false,
        enableGoogleTagManager: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        requestDemoCta: false,
        ...getProductComparePageLocals("pagerduty")!,
        onlyShowCompareTable: false,
        seo: {
          ...getPageSEO("/compare/pagerduty"),
          fullCanonicalUrl: "https://oneuptime.com/compare/pagerduty",
        },
      },
    );

    expect(html).toContain("Capability Scorecard");
    expect(html).toContain('id="hero-stage-tabs"');
    expect(html).toContain('id="compare-switch-chip"');
    expect(html).toContain('id="compare-sticky-bar"');
    expect(html).toContain('id="competitor-switcher-menu"');
    expect(html).toContain('id="architecture-gap-title"');
    expect(html).toContain('id="consolidation-title"');
    expect(html).toContain('id="live-tour-title"');
    expect(html).toContain("data-tour-tab");
    expect(html).toContain('id="compare-ai-title"');
    expect(html).toContain('id="compare-ai-tabs"');
    expect(html).toContain('id="compare-platform-title"');
    expect(html).toContain('id="platform-pillar-tabs"');
    expect(html).toContain('id="monitor-catalog-title"');
    expect(html).toContain('id="workflow-scenarios-title"');
    expect(html).toContain('id="scenario-tabs"');
    expect(html).toContain('id="matrix-summary"');
    expect(html).toContain("data-matrix-cat");
    expect(html).toContain('id="matrix-search"');
    expect(html).toContain('id="matrix-diff-toggle"');
    expect(html).toContain('id="sovereignty-title"');
    expect(html).toContain('id="deploy-cmd-tabs"');
    expect(html).toContain('id="migration-title"');
    expect(html).toContain('id="compare-import-mock"');
    expect(html).toContain('id="compare-import-mapping"');
    expect(html).toContain('id="compare-faq-title"');
    expect(html).toContain('id="related-compare-title"');
    expect(html).toContain("Sign up free — no credit card");
    expect(html).not.toContain("Hidden Costs");
    expect(html).not.toContain("Pricing Tiers");
    // The testimonial strip is gone: its quotes rendered empty.
    expect(html).not.toContain("compare-reviews-title");
  });
});
