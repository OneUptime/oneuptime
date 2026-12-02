import { describe, expect, test } from "@jest/globals";
import Handlebars from "handlebars";
import fs from "fs";
import Path from "path";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import "../../FeatureSet/Notification/Utils/Handlebars";

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "../../FeatureSet/Notification/Templates",
);
const PARTIALS_DIR: string = Path.join(TEMPLATES_DIR, "Partials");

for (const filename of fs.readdirSync(PARTIALS_DIR)) {
  const match: RegExpMatchArray | null = filename.match(/^(.*)\.hbs$/u);

  if (match) {
    Handlebars.registerPartial(
      match[1]!,
      fs.readFileSync(Path.join(PARTIALS_DIR, filename), "utf8"),
    );
  }
}

function render(
  template: EmailTemplateType,
  vars: Record<string, unknown>,
): string {
  const source: string = fs.readFileSync(
    Path.join(TEMPLATES_DIR, template),
    "utf8",
  );

  return Handlebars.compile(source)({
    year: 2026,
    ...vars,
  });
}

describe("email dark-mode CSS and preheader padding", () => {
  test("includes color-scheme meta tags, dark-mode media query, Outlook dark selectors, and high-contrast primary CTA override", () => {
    const html: string = render(EmailTemplateType.AcknowledgeIncident, {
      incidentNumber: "#42",
      incidentTitle: "Checkout API down",
      projectName: "Production",
      currentState: "Identified",
      incidentSeverity: "Critical",
      incidentSeverityColor: "#dc2626",
      incidentSeverityTextColor: "#b91c1c",
      acknowledgeIncidentLink: "https://oneuptime.test/ack/42",
      preheader: "Critical · Identified · Checkout API · Database timeout",
    });

    expect(html).toContain('<meta name="color-scheme" content="light dark">');
    expect(html).toContain(
      '<meta name="supported-color-schemes" content="light dark">',
    );
    expect(html).toContain(
      ":root { color-scheme: light dark; supported-color-schemes: light dark; }",
    );
    expect(html).toContain("@media (prefers-color-scheme: dark)");
    expect(html).toContain("[data-ogsc]");
    expect(html).toContain("[data-ogsb]");
    // High-contrast inverted primary button in dark mode (fixes dark-on-dark #111111 button).
    expect(html).toContain(
      ".st-Button-primary .st-Button-link { background-color: #f8fafc !important; border-color: #f8fafc !important; color: #0f172a !important; }",
    );
    expect(html).toContain(
      ".st-WarningBanner { background-color: #451a03 !important; border-color: #92400e !important; color: #fde68a !important; }",
    );
    expect(html).toContain('class="st-Email st-Bg"');
    expect(html).toContain('class="st-Card"');
    expect(html).toContain('class="st-Button-primary"');
    expect(html).toContain('class="st-WarningBanner"');
    expect(html).toContain('class="st-Footer"');
  });

  test("pads the hidden preheader with invisible zwnj/nbsp characters without setting a text color", () => {
    const html: string = render(
      EmailTemplateType.IncidentOwnerResourceCreated,
      {
        incidentNumber: "#12",
        incidentTitle: "Checkout API latency",
        projectName: "Production",
        currentState: "Identified",
        incidentSeverity: "Major",
        incidentSeverityColor: "#f59e0b",
        incidentSeverityTextColor: "#b45309",
        incidentViewLink: "https://oneuptime.test/incidents/12",
        preheader: "Major · Identified · Checkout API",
      },
    );

    const preheaderMatch: RegExpMatchArray | null = html.match(
      /<div style="display: none;[^"]*">([\s\S]*?)<\/div>/,
    );

    expect(preheaderMatch).not.toBeNull();
    expect(preheaderMatch![0]).not.toMatch(/color\s*:/i);
    expect(preheaderMatch![1]).toContain(
      "Major · Identified · Checkout API&zwnj;&nbsp;",
    );
  });
});

describe("above-the-fold CTA and top severity/status hierarchy", () => {
  test("AcknowledgeIncident renders SeverityBadge above EmailTitle and ACTION REQUIRED + Acknowledge button above the detail card", () => {
    const html: string = render(EmailTemplateType.AcknowledgeIncident, {
      incidentNumber: "#42",
      incidentTitle: "Checkout API down",
      projectName: "Production",
      currentState: "Identified",
      currentStateColor: "#ef4444",
      currentStateTextColor: "#b91c1c",
      incidentSeverity: "Critical",
      incidentSeverityColor: "#dc2626",
      incidentSeverityTextColor: "#b91c1c",
      resourcesAffected: "Checkout API",
      rootCause: "<p>Primary database failover stalled</p>",
      incidentDescription: "<p>Long description paragraph...</p>",
      acknowledgeIncidentLink: "https://oneuptime.test/ack/42",
      passOnLink: "https://oneuptime.test/escalate/42",
    });

    const badgeAt: number = html.indexOf('class="st-Badge-severity"');
    const titleAt: number = html.indexOf('<h1 class="st-EmailTitle"');
    const warningAt: number = html.indexOf('class="st-WarningBanner"');
    const ackButtonAt: number = html.indexOf(">Acknowledge Incident</a>");
    const detailCardAt: number = html.indexOf('class="st-DetailCard"');
    const escalateButtonAt: number = html.indexOf(">Escalate</a>");

    expect(badgeAt).toBeGreaterThan(-1);
    expect(badgeAt).toBeLessThan(titleAt);
    expect(warningAt).toBeGreaterThan(titleAt);
    expect(ackButtonAt).toBeGreaterThan(warningAt);
    expect(ackButtonAt).toBeLessThan(detailCardAt);
    expect(escalateButtonAt).toBeGreaterThan(detailCardAt);
  });

  test("AcknowledgeAlert renders SeverityBadge above EmailTitle and ACTION REQUIRED + Acknowledge button above the detail card", () => {
    const html: string = render(EmailTemplateType.AcknowledgeAlert, {
      alertNumber: "#88",
      alertTitle: "High CPU on payments-pod",
      projectName: "Production",
      currentState: "Firing",
      currentStateColor: "#ef4444",
      currentStateTextColor: "#b91c1c",
      alertSeverity: "High",
      alertSeverityColor: "#ea580c",
      alertSeverityTextColor: "#c2410c",
      resourcesAffected: "payments-pod",
      rootCause: "<p>CPU sustained above 95%</p>",
      alertDescription: "<p>Detailed runbook context...</p>",
      acknowledgeAlertLink: "https://oneuptime.test/ack-alert/88",
      passOnLink: "https://oneuptime.test/escalate-alert/88",
    });

    const badgeAt: number = html.indexOf('class="st-Badge-severity"');
    const titleAt: number = html.indexOf('<h1 class="st-EmailTitle"');
    const warningAt: number = html.indexOf('class="st-WarningBanner"');
    const ackButtonAt: number = html.indexOf(">Acknowledge Alert</a>");
    const detailCardAt: number = html.indexOf('class="st-DetailCard"');
    const escalateButtonAt: number = html.indexOf(">Escalate</a>");

    expect(badgeAt).toBeGreaterThan(-1);
    expect(badgeAt).toBeLessThan(titleAt);
    expect(warningAt).toBeGreaterThan(titleAt);
    expect(ackButtonAt).toBeGreaterThan(warningAt);
    expect(ackButtonAt).toBeLessThan(detailCardAt);
    expect(escalateButtonAt).toBeGreaterThan(detailCardAt);
  });

  test("IncidentOwnerResourceCreated, AlertOwnerResourceCreated, MonitorOwnerStatusChanged, and SubscriberIncidentCreated surface SeverityBadge above EmailTitle", () => {
    const cases: Array<{
      template: EmailTemplateType;
      vars: Record<string, unknown>;
    }> = [
      {
        template: EmailTemplateType.IncidentOwnerResourceCreated,
        vars: {
          incidentNumber: "#7",
          incidentTitle: "API errors",
          projectName: "Acme",
          incidentSeverity: "Critical",
          incidentSeverityColor: "#dc2626",
          incidentSeverityTextColor: "#b91c1c",
          incidentViewLink: "https://oneuptime.test/incidents/7",
        },
      },
      {
        template: EmailTemplateType.AlertOwnerResourceCreated,
        vars: {
          alertNumber: "#9",
          alertTitle: "Disk full",
          projectName: "Acme",
          severityBadgeText: "Critical",
          severityColor: "#dc2626",
          severityTextColor: "#b91c1c",
          alertViewLink: "https://oneuptime.test/alerts/9",
        },
      },
      {
        template: EmailTemplateType.MonitorOwnerStatusChanged,
        vars: {
          monitorName: "Checkout API",
          currentStatus: "Offline",
          currentStatusColor: "#dc2626",
          currentStatusTextColor: "#b91c1c",
          previousStatus: "Operational",
          previousStatusColor: "#16a34a",
          previousStatusTextColor: "#15803d",
          monitorViewLink: "https://oneuptime.test/monitors/1",
        },
      },
      {
        template: EmailTemplateType.SubscriberIncidentCreated,
        vars: {
          statusPageName: "Acme Status",
          incidentTitle: "Checkout disruption",
          incidentSeverity: "Major",
          incidentSeverityColor: "#f59e0b",
          incidentSeverityTextColor: "#b45309",
          statusPageUrl: "https://status.acme.test",
        },
      },
    ];

    for (const entry of cases) {
      const html: string = render(entry.template, entry.vars);
      const badgeAt: number = html.indexOf('class="st-Badge-severity"');
      const titleAt: number = html.indexOf('<h1 class="st-EmailTitle"');

      expect(badgeAt).toBeGreaterThan(-1);
      expect(badgeAt).toBeLessThan(titleAt);
    }

    const incidentOwnerHtml: string = render(
      EmailTemplateType.IncidentOwnerResourceCreated,
      {
        incidentNumber: "#7",
        incidentTitle: "API errors",
        projectName: "Acme",
        incidentViewLink: "https://oneuptime.test/incidents/7",
      },
    );
    expect(incidentOwnerHtml).not.toContain("by clicking on the button below");

    const monitorOwnerHtml: string = render(
      EmailTemplateType.MonitorOwnerStatusChanged,
      {
        monitorName: "Checkout API",
        currentStatus: "Offline",
        monitorViewLink: "https://oneuptime.test/monitors/1",
      },
    );
    expect(monitorOwnerHtml).not.toContain("by clicking on the button below");
  });
});
