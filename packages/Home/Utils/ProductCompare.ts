import Dictionary from "Common/Types/Dictionary";
import { getCompareMark } from "./CompareMark";
import { IncidentResponseProducts } from "./ProductCompareIncidentResponse";
import { ObservabilityCloudProducts } from "./ProductCompareObservabilityCloud";
import { ObservabilityOpenProducts } from "./ProductCompareObservabilityOpen";
import { StatusPageProducts } from "./ProductCompareStatusPages";
import {
  CapabilityScorecardItem,
  Category,
  CompareCardSummary,
  CompareGroupKey,
  CompareIndexGroup,
  FAQ,
  Item,
  ItemType,
  KeyDifference,
  KeyDifferenceIcon,
  PricingTier,
  Product,
  ScorecardStatus,
  UseCaseComparison,
  WorkflowScenario,
} from "./ProductCompareTypes";
import { UptimeMonitoringProducts } from "./ProductCompareUptime";

export {
  CapabilityScorecardItem,
  Category,
  CompareCardSummary,
  CompareGroupKey,
  CompareIndexGroup,
  FAQ,
  Item,
  ItemType,
  KeyDifference,
  KeyDifferenceIcon,
  PricingTier,
  Product,
  ScorecardStatus,
  UseCaseComparison,
  WorkflowScenario,
};

/*
 * All 29 product comparison entries assembled in canonical slug order.
 * Each category module lives at top-level Home/Utils/ so ClaimsGovernance.test.ts
 * automatically scans every single line of comparison copy.
 */
const products: Dictionary<Product> = {
  pagerduty: IncidentResponseProducts["pagerduty"]!,
  "statuspage.io": StatusPageProducts["statuspage.io"]!,
  pingdom: UptimeMonitoringProducts["pingdom"]!,
  datadog: ObservabilityCloudProducts["datadog"]!,
  newrelic: ObservabilityCloudProducts["newrelic"]!,
  "better-uptime": UptimeMonitoringProducts["better-uptime"]!,
  "uptime-robot": UptimeMonitoringProducts["uptime-robot"]!,
  checkly: UptimeMonitoringProducts["checkly"]!,
  "incident.io": IncidentResponseProducts["incident.io"]!,
  signoz: ObservabilityOpenProducts["signoz"]!,
  opsgenie: IncidentResponseProducts["opsgenie"]!,
  squadcast: IncidentResponseProducts["squadcast"]!,
  firehydrant: IncidentResponseProducts["firehydrant"]!,
  rootly: IncidentResponseProducts["rootly"]!,
  xmatters: IncidentResponseProducts["xmatters"]!,
  grafana: ObservabilityCloudProducts["grafana"]!,
  dynatrace: ObservabilityCloudProducts["dynatrace"]!,
  splunk: ObservabilityCloudProducts["splunk"]!,
  sentry: ObservabilityOpenProducts["sentry"]!,
  appdynamics: ObservabilityCloudProducts["appdynamics"]!,
  elastic: ObservabilityOpenProducts["elastic"]!,
  site24x7: UptimeMonitoringProducts["site24x7"]!,
  cronitor: UptimeMonitoringProducts["cronitor"]!,
  "healthchecks-io": UptimeMonitoringProducts["healthchecks-io"]!,
  instatus: StatusPageProducts["instatus"]!,
  freshping: UptimeMonitoringProducts["freshping"]!,
  prometheus: ObservabilityOpenProducts["prometheus"]!,
  zabbix: ObservabilityOpenProducts["zabbix"]!,
  nagios: ObservabilityOpenProducts["nagios"]!,
};

interface CompareGroupDefinition {
  key: CompareGroupKey;
  title: string;
  subtitle: string;
  slugs: Array<string>;
}

const COMPARE_GROUP_DEFINITIONS: Array<CompareGroupDefinition> = [
  {
    key: "incident-response",
    title: "Incident Response & On-Call",
    subtitle:
      "Go beyond alerting hubs that stop at the page—unify on-call rotations, live call routing, monitoring, OpenTelemetry telemetry, and AI fix PRs.",
    slugs: [
      "pagerduty",
      "incident.io",
      "opsgenie",
      "squadcast",
      "firehydrant",
      "rootly",
      "xmatters",
    ],
  },
  {
    key: "observability",
    title: "Monitoring & Observability",
    subtitle:
      "Replace proprietary APM lock-in and multi-backend DIY sprawl with one OpenTelemetry-native, Apache 2.0 platform covering logs, metrics, traces, profiling, RUM, and incidents.",
    slugs: [
      "datadog",
      "newrelic",
      "signoz",
      "grafana",
      "dynatrace",
      "splunk",
      "sentry",
      "appdynamics",
      "elastic",
      "prometheus",
      "zabbix",
      "nagios",
    ],
  },
  {
    key: "uptime-monitoring",
    title: "Uptime & Synthetic Monitoring",
    subtitle:
      "Connect global and private Playwright synthetics straight to backend traces, logs, on-call rotations, unlimited status pages, and AI root-cause fixes.",
    slugs: [
      "pingdom",
      "better-uptime",
      "uptime-robot",
      "checkly",
      "site24x7",
      "cronitor",
      "healthchecks-io",
      "freshping",
    ],
  },
  {
    key: "status-pages",
    title: "Status Pages",
    subtitle:
      "Publish unlimited public and SSO-protected private status pages that update automatically from live monitors, telemetry, and incident workflows.",
    slugs: ["statuspage.io", "instatus"],
  },
];

// Export helper returning all available comparison slugs (used by sitemap, routes, and tests).
export const getProductCompareSlugs: () => Array<string> =
  (): Array<string> => {
    return Object.keys(products);
  };

const toCardSummary: (slug: string) => CompareCardSummary | null = (
  slug: string,
): CompareCardSummary | null => {
  const product: Product | undefined = products[slug];
  if (!product) {
    return null;
  }

  return {
    slug,
    productName: product.productName,
    competitorArchetype: product.competitorArchetype,
    tagline: product.tagline,
    cardHighlights: product.cardHighlights,
    mark: getCompareMark(product),
  };
};

// Curated groups for /compare; any new slug not listed is appended under "More comparisons".
export const getCompareIndexGroups: (
  allSlugs?: Array<string>,
) => Array<CompareIndexGroup> = (
  allSlugs: Array<string> = getProductCompareSlugs(),
): Array<CompareIndexGroup> => {
  const usedSlugs: Set<string> = new Set<string>();

  const groups: Array<CompareIndexGroup> = COMPARE_GROUP_DEFINITIONS.map(
    (definition: CompareGroupDefinition): CompareIndexGroup => {
      const items: Array<CompareCardSummary> = definition.slugs
        .filter((slug: string) => {
          return allSlugs.includes(slug);
        })
        .map((slug: string) => {
          usedSlugs.add(slug);
          return toCardSummary(slug);
        })
        .filter(
          (card: CompareCardSummary | null): card is CompareCardSummary => {
            return card !== null;
          },
        );

      return {
        key: definition.key,
        title: definition.title,
        subtitle: definition.subtitle,
        items,
      };
    },
  ).filter((group: CompareIndexGroup) => {
    return group.items.length > 0;
  });

  const remaining: Array<string> = allSlugs.filter((slug: string) => {
    return !usedSlugs.has(slug);
  });

  if (remaining.length > 0) {
    groups.push({
      key: "more",
      title: "More comparisons",
      subtitle:
        "See how OneUptime stacks up across additional monitoring and reliability tools.",
      items: remaining
        .map(toCardSummary)
        .filter(
          (card: CompareCardSummary | null): card is CompareCardSummary => {
            return card !== null;
          },
        ),
    });
  }

  return groups;
};

// Related comparisons in the same category for cross-navigation on /compare/:product.
export const getRelatedComparisons: (
  slug: string,
  limit?: number,
) => Array<CompareCardSummary> = (
  slug: string,
  limit: number = 4,
): Array<CompareCardSummary> => {
  const current: Product | undefined = products[slug];
  if (!current) {
    return [];
  }

  const sameGroup: Array<string> = getProductCompareSlugs().filter(
    (candidate: string) => {
      return candidate !== slug && products[candidate]?.group === current.group;
    },
  );

  // Fill with flagship comparisons if the current group is small (e.g., status pages).
  const flagships: Array<string> = [
    "pagerduty",
    "datadog",
    "statuspage.io",
    "grafana",
    "better-uptime",
  ].filter((candidate: string) => {
    return candidate !== slug && !sameGroup.includes(candidate);
  });

  return [...sameGroup, ...flagships]
    .slice(0, limit)
    .map(toCardSummary)
    .filter((card: CompareCardSummary | null): card is CompareCardSummary => {
      return card !== null;
    });
};

export default (productName: string): Product => {
  if (!Object.prototype.hasOwnProperty.call(products, productName)) {
    return undefined as unknown as Product;
  }
  return products[productName] as Product;
};
