/*
 * Help for Verify Production Health: post-action verification using canary
 * scoring or single-service telemetry, SLO, and monitor checks.
 */

import ComponentDocumentation, {
  ComponentDocumentationNoteType,
} from "./ComponentDocumentation";
import {
  ComponentDocumentationContext,
  ownReference,
} from "./DocumentationContext";
import { WorkflowDocsPaths, docsLink } from "./DocumentationLinks";

export type ProductionVerifyDocumentationFunction = (
  context: ComponentDocumentationContext,
) => ComponentDocumentation;

export const getVerifyProductionHealthDocumentation: ProductionVerifyDocumentationFunction =
  (context: ComponentDocumentationContext): ComponentDocumentation => {
    return {
      summary:
        "Verifies live production health for a service using canary scoring or error rate, latency, exception, SLO, and monitor checks.",
      steps: [
        "Pick the target service in **Service ID** and set **Window (Minutes)** for the lookback window.",
        "Fill in both **Baseline Version** and **Canary Version** for statistical canary scoring, or leave both empty for single-service threshold checks.",
        "Connect **Healthy** to continue and **Regressed** to alert or roll back.",
      ],
      examples: [
        {
          title: "Verify a canary release",
          fields: [
            { name: "Window (Minutes)", value: "10" },
            { name: "Baseline Version", value: "1.4.0" },
            { name: "Canary Version", value: "1.5.0" },
          ],
          description: `Read \`${ownReference(context, "health-score")}\` and \`${ownReference(context, "summary")}\` in notifications or rollback steps.`,
        },
      ],
      notes: [
        {
          type: ComponentDocumentationNoteType.Warning,
          text: "Verification fails closed by default and routes to **Regressed** when telemetry is missing; enable **Allow Insufficient Data** only for low-traffic services.",
        },
        {
          type: ComponentDocumentationNoteType.Tip,
          text: "Turn on **Check SLOs** and **Check Monitors** to also catch deployment freezes, burn-rate breaches, and unhealthy monitors.",
        },
      ],
      learnMore: [
        {
          title: "Canary comparison vs single-service checks",
          paragraphs: [
            "When **Baseline Version** and **Canary Version** are set, the step scores simultaneous cohorts over the same window across error rate, exception rate, and p50/p95/p99 latency.",
            "Without version cohorts, it checks live span error rate, optional **Max P99 Latency (ms)**, optional **Max Exception Rate (%)**, and any enabled SLO or monitor checks.",
          ],
        },
      ],
      links: [
        docsLink("Component outputs guide", WorkflowDocsPaths.componentOutputs),
        docsLink("Workflow runs and logs", WorkflowDocsPaths.runsAndLogs),
      ],
    };
  };
