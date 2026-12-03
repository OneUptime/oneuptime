import ProviderLogo from "Common/Types/ProviderLogo/ProviderLogo";
import { GuideMark } from "./Integrations/OpenTelemetry/GuidePage";

export interface FAQ {
  question: string;
  answer: string;
}

export enum ItemType {
  Item = "item",
  Category = "category",
}

export interface Item {
  title: string;
  description: string;
  productColumn: string;
  oneuptimeColumn: string;
}

export interface Category {
  name: string;
  data: Array<Item>;
}

export type KeyDifferenceIcon =
  | "ai"
  | "unified"
  | "observability"
  | "monitoring"
  | "status-page"
  | "on-call"
  | "incident"
  | "open-source"
  | "air-gapped"
  | "infrastructure"
  | "automation"
  | "security";

export interface KeyDifference {
  title: string;
  description: string;
  icon: KeyDifferenceIcon | string;
}

export type ScorecardStatus = "missing" | "partial" | "addon" | "core";

export interface CapabilityScorecardItem {
  pillar: string;
  competitorStatus: ScorecardStatus;
  competitorLabel: string;
  oneuptimeLabel: string;
}

export interface WorkflowScenario {
  tag: string;
  scenario: string;
  competitorExperience: string;
  competitorOutcome: string;
  oneuptimeExperience: string;
  oneuptimeOutcome: string;
}

/*
 * Kept for backwards type compatibility with external consumers and tests.
 * Active comparison pages focus on engineering and product value rather than pricing tables.
 */
export interface PricingTier {
  name: string;
  price: string;
  period: string;
  features: Array<string>;
  limitations: Array<string>;
}

export interface UseCaseComparison {
  scenario: string;
  competitorSolution: string;
  competitorCost: string;
  oneuptimeSolution: string;
  oneuptimeCost: string;
}

export type CompareGroupKey =
  | "incident-response"
  | "observability"
  | "uptime-monitoring"
  | "status-pages";

export interface CompareCardSummary {
  slug: string;
  productName: string;
  competitorArchetype: string;
  tagline: string;
  cardHighlights: Array<string>;
  mark: GuideMark;
}

export interface CompareIndexGroup {
  key: CompareGroupKey | "more";
  title: string;
  subtitle: string;
  items: Array<CompareCardSummary>;
}

export interface Product {
  productName: string;
  /*
   * The tool's official mark where the logo registry has one (drawn inline in
   * the page's grey, Utils/ProviderLogoMarkup), else its initials on the same
   * tile: never an image of the tool's logo, never in its colours.
   */
  logo?: ProviderLogo | undefined;
  group: CompareGroupKey;
  competitorArchetype: string;
  heroHeadline: string;
  tagline: string;
  verdictSummary: string;
  cardHighlights: Array<string>;
  scorecard: Array<CapabilityScorecardItem>;
  competitorLimitations: Array<string>;
  oneuptimeAdvantages: Array<string>;
  workflowScenarios: Array<WorkflowScenario>;
  price: string;
  oneuptimePrice: string;
  description: string;
  descriptionLine2: string;
  competitorFocus: string;
  oneuptimeFocus: string;
  annualSavings: string;
  faq: Array<FAQ>;
  items: Array<Category>;
  keyDifferences: Array<KeyDifference>;
  oneUptimeDescription: string;
  productDescription: string;
  competitorPricingTiers?: Array<PricingTier>;
  hiddenCosts?: Array<string>;
  migrationBenefits?: Array<string>;
  useCases?: Array<UseCaseComparison>;
  lastUpdated?: string;
}
