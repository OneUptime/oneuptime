import { describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import path from "path";
import { OneUptimeLogoUrl } from "../../../Server/Utils/VendorAssets";

/*
 * The public acknowledge page, rendered.
 *
 * https://github.com/OneUptime/oneuptime/issues/3457 reported two things about
 * it: the OneUptime logo rendered as a broken image, and the page carried no
 * information about the alert at all - just its title and a button. These
 * tests render the real templates and assert on the HTML a browser is handed,
 * because both failures are only visible in the output.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const ACKNOWLEDGE_VIEW: string = path.join(
  REPOSITORY_ROOT,
  "Common",
  "Server",
  "Views",
  "AcknowledgeUserOnCallNotification.ejs",
);

const VIEW_MESSAGE_VIEW: string = path.join(
  REPOSITORY_ROOT,
  "Common",
  "Server",
  "Views",
  "ViewMessage.ejs",
);

const IDENTITY_MESSAGE_VIEW: string = path.join(
  REPOSITORY_ROOT,
  "App",
  "FeatureSet",
  "Identity",
  "Views",
  "Message.ejs",
);

type RenderFunction = (
  viewPath: string,
  variables: Record<string, unknown>,
) => string;

const render: RenderFunction = (
  viewPath: string,
  variables: Record<string, unknown>,
): string => {
  return ejs.render(fs.readFileSync(viewPath, "utf8"), variables, {
    filename: viewPath,
  });
};

const ACKNOWLEDGE_BASE: Record<string, unknown> = {
  title: "Acknowledge Alert - CPU above 90% on prod-web-1",
  message: "Do you want to acknowledge this Alert?",
  acknowledgeText: "Acknowledge Alert",
  acknowledgeUrl:
    "https://oneuptime.example.com/api/user-on-call-log-timeline/acknowledge/1",
};

const ALERT_CONTEXT: Record<string, unknown> = {
  resourceNumber: "ALT-42",
  resourceTitle: "CPU above 90% on prod-web-1",
  resourceDescription: "CPU has been pinned for fifteen minutes.",
  details: [
    { label: "Severity", value: "Critical", color: "#dc2626" },
    { label: "Current State", value: "Created", color: "#f59e0b" },
    { label: "Project", value: "Acme Production", color: "" },
    { label: "Monitor", value: "prod-web-1 CPU", color: "" },
    { label: "Raised At", value: "Jan 15, 2026, 4:30 AM EST", color: "" },
  ],
};

describe("the logo the acknowledge page loads", () => {
  /*
   * The reported broken image. `/img/...` is served by the Home container, and
   * nginx routes "/" to App on every install with billing off - which is every
   * self-hosted install - so the page asked a service that has no such route.
   * The logo now comes from the prefix Common mounts in every service.
   *
   * Each page takes its logo from one shared partial (Views/Partials/
   * ProductLogo.ejs), so these read the HTML the page renders, partials
   * included. With no branding of the installation's own, that is OneUptime's
   * logo.
   */
  const MESSAGE_BASE: Record<string, unknown> = {
    title: "Alert acknowledged",
    message: "This alert has already been acknowledged.",
    viewDetailsUrl: "https://oneuptime.example/dashboard/alerts/1",
    viewDetailsText: "View Alert",
  };

  const VIEWS_WITH_A_LOGO: Array<[string, string, Record<string, unknown>]> = [
    ["acknowledge page", ACKNOWLEDGE_VIEW, ACKNOWLEDGE_BASE],
    ["already-acknowledged page", VIEW_MESSAGE_VIEW, MESSAGE_BASE],
    ["SSO message page", IDENTITY_MESSAGE_VIEW, MESSAGE_BASE],
  ];

  test("is served from a path every service mounts", () => {
    for (const [label, viewPath, variables] of VIEWS_WITH_A_LOGO) {
      const html: string = render(viewPath, variables);

      expect([label, html.includes(`src="${OneUptimeLogoUrl}"`)]).toEqual([
        label,
        true,
      ]);
    }
  });

  test("is not the Home-only path that 404'd", () => {
    for (const [label, viewPath, variables] of VIEWS_WITH_A_LOGO) {
      const html: string = render(viewPath, variables);

      expect([label, html.includes("/img/3-transparent.svg")]).toEqual([
        label,
        false,
      ]);
    }
  });

  test("survives into the rendered HTML", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
    });

    expect(html).toContain(`src="${OneUptimeLogoUrl}"`);
    expect(html).toContain('alt="OneUptime"');
  });
});

describe("the acknowledge page's alert context", () => {
  test("shows the severity, state, project, monitor and time it was raised", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
    });

    expect(html).toContain("Severity");
    expect(html).toContain("Critical");
    expect(html).toContain("Current State");
    expect(html).toContain("Created");
    expect(html).toContain("Project");
    expect(html).toContain("Acme Production");
    expect(html).toContain("Monitor");
    expect(html).toContain("prod-web-1 CPU");
    expect(html).toContain("Raised At");
    expect(html).toContain("Jan 15, 2026, 4:30 AM EST");
  });

  test("shows the description and the resource number", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
    });

    expect(html).toContain("CPU has been pinned for fifteen minutes.");
    expect(html).toContain("ALT-42");
  });

  test("still renders the acknowledge button, and where it posts", () => {
    /*
     * The context is an addition, not a replacement. Whatever else the page
     * shows, the reason the engineer opened it must still be there.
     */
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
    });

    expect(html).toContain("Acknowledge Alert");
    expect(html).toContain(
      '<form method="POST" action="https://oneuptime.example.com/api/user-on-call-log-timeline/acknowledge/1"',
    );
  });

  test("draws a swatch for a colour and none for a row without one", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
    });

    // The page's body: its head styles the dark theme's ground (Partials/Theme.ejs).
    const body: string = html.slice(html.indexOf("<body"));

    expect(body).toContain("background-color: #dc2626");
    expect(body).toContain("background-color: #f59e0b");
    expect((body.match(/background-color:/g) || []).length).toBe(2);
  });
});

describe("the acknowledge page without any context", () => {
  /*
   * Reachable whenever the resource the notification pointed at has since been
   * deleted. Losing the description must never cost the engineer the button.
   */
  test("renders from the same locals it always took", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, ACKNOWLEDGE_BASE);

    expect(html).toContain("Do you want to acknowledge this Alert?");
    expect(html).toContain("Acknowledge Alert");
    expect(html).toContain(`src="${OneUptimeLogoUrl}"`);
  });

  test("renders with the context locals present but empty", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      resourceNumber: "",
      resourceTitle: "",
      resourceDescription: "",
      details: [],
    });

    expect(html).toContain("Acknowledge Alert");
    expect(html).not.toContain("<dl");
  });

  test("shows the title alone when only the title survived", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      resourceNumber: "",
      resourceTitle: "CPU above 90% on prod-web-1",
      resourceDescription: "",
      details: [],
    });

    expect(html).toContain("CPU above 90% on prod-web-1");
    expect(html).not.toContain("<dl");
  });
});

describe("the acknowledge page escapes what the project typed", () => {
  test("escapes markup in the title and description", () => {
    /*
     * An alert title is whatever a monitor template produced, and a
     * description is free text somebody typed. Neither is markup.
     */
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      resourceNumber: "",
      resourceTitle: "<script>alert(1)</script>",
      resourceDescription: "<img src=x onerror=alert(2)>",
      details: [],
    });

    expect(html).not.toContain("<script>alert(1)</script>");
    expect(html).not.toContain("<img src=x onerror=alert(2)>");
    expect(html).toContain("&lt;script&gt;");
  });

  test("escapes markup in a detail label and value", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      resourceNumber: "",
      resourceTitle: "Alert",
      resourceDescription: "",
      details: [
        {
          label: "<b>Severity</b>",
          value: "<i>Critical</i>",
          color: "",
        },
      ],
    });

    expect(html).not.toContain("<b>Severity</b>");
    expect(html).not.toContain("<i>Critical</i>");
    expect(html).toContain("&lt;b&gt;Severity&lt;/b&gt;");
  });

  test("cannot be made to break out of the swatch's style attribute", () => {
    /*
     * The builder drops anything that is not a hex colour before it reaches
     * here; this is the second line of defence in the template itself.
     */
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      resourceNumber: "",
      resourceTitle: "Alert",
      resourceDescription: "",
      details: [
        {
          label: "Severity",
          value: "Critical",
          color: '#fff" onmouseover="alert(1)',
        },
      ],
    });

    expect(html).not.toContain('onmouseover="alert(1)"');
    expect(html).toContain("&#34;");
  });
});

describe("the already-acknowledged page", () => {
  test("shows the same context so a second visit is not a blank page", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, {
      title: "Notification Already Acknowledged - CPU above 90% on prod-web-1",
      message: "This notification has already been acknowledged.",
      viewDetailsText: "View Alert",
      viewDetailsUrl: "https://oneuptime.example.com/dashboard/1/alerts/2",
      ...ALERT_CONTEXT,
    });

    expect(html).toContain("Critical");
    expect(html).toContain("Acme Production");
    expect(html).toContain("prod-web-1 CPU");
    expect(html).toContain("View Alert");
    expect(html).toContain(
      'href="https://oneuptime.example.com/dashboard/1/alerts/2"',
    );
  });

  test("still renders with only the locals it always took", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, {
      title: "Notification Already Acknowledged",
      message: "This notification has already been acknowledged.",
      viewDetailsText: "View Incident",
      viewDetailsUrl: "https://oneuptime.example.com/dashboard/1/incidents/2",
    });

    expect(html).toContain("View Incident");
    expect(html).not.toContain("<dl");
  });
});

describe("every resource type reaches the page intact", () => {
  /*
   * The issue was filed about an alert. The same page is what an incident, an
   * alert episode and an incident episode all page people through, and each
   * one carries a different set of rows.
   */
  const CASES: Array<{
    label: string;
    variables: Record<string, unknown>;
    expected: Array<string>;
  }> = [
    {
      label: "Alert",
      variables: {
        title: "Acknowledge Alert - CPU above 90%",
        message: "Do you want to acknowledge this Alert?",
        acknowledgeText: "Acknowledge Alert",
        acknowledgeUrl: "https://oneuptime.example.com/api/ack/1",
        resourceNumber: "ALT-42",
        resourceTitle: "CPU above 90%",
        resourceDescription: "",
        details: [
          { label: "Severity", value: "Critical", color: "#dc2626" },
          { label: "Monitor", value: "prod-web-1 CPU", color: "" },
        ],
      },
      expected: ["Acknowledge Alert", "ALT-42", "Critical", "prod-web-1 CPU"],
    },
    {
      label: "Incident",
      variables: {
        title: "Acknowledge Incident - Checkout is down",
        message: "Do you want to acknowledge this Incident?",
        acknowledgeText: "Acknowledge Incident",
        acknowledgeUrl: "https://oneuptime.example.com/api/ack/2",
        resourceNumber: "INC-7",
        resourceTitle: "Checkout is down",
        resourceDescription: "Customers cannot complete payment.",
        details: [
          { label: "Severity", value: "SEV1", color: "#b91c1c" },
          { label: "Monitors", value: "Checkout API", color: "" },
          {
            label: "Declared At",
            value: "Jan 15, 2026, 9:30 AM UTC",
            color: "",
          },
        ],
      },
      expected: [
        "Acknowledge Incident",
        "INC-7",
        "SEV1",
        "Checkout API",
        "Declared At",
        "Customers cannot complete payment.",
      ],
    },
    {
      label: "Alert Episode",
      variables: {
        title: "Acknowledge Alert Episode - Elevated error rate",
        message: "Do you want to acknowledge this Alert Episode?",
        acknowledgeText: "Acknowledge Alert Episode",
        acknowledgeUrl: "https://oneuptime.example.com/api/ack/3",
        resourceNumber: "AEP-3",
        resourceTitle: "Elevated error rate",
        resourceDescription: "",
        details: [
          { label: "Severity", value: "High", color: "#ea580c" },
          { label: "Alerts In Episode", value: "5", color: "" },
        ],
      },
      expected: [
        "Acknowledge Alert Episode",
        "AEP-3",
        "Alerts In Episode",
        "Elevated error rate",
      ],
    },
    {
      label: "Incident Episode",
      variables: {
        title: "Acknowledge Incident Episode - Payments degradation",
        message: "Do you want to acknowledge this Incident Episode?",
        acknowledgeText: "Acknowledge Incident Episode",
        acknowledgeUrl: "https://oneuptime.example.com/api/ack/4",
        resourceNumber: "IEP-9",
        resourceTitle: "Payments degradation",
        resourceDescription: "",
        details: [
          { label: "Severity", value: "SEV2", color: "#d97706" },
          { label: "Incidents In Episode", value: "2", color: "" },
        ],
      },
      expected: [
        "Acknowledge Incident Episode",
        "IEP-9",
        "Incidents In Episode",
        "Payments degradation",
      ],
    },
  ];

  for (const testCase of CASES) {
    test(`renders a(n) ${testCase.label} notification`, () => {
      const html: string = render(ACKNOWLEDGE_VIEW, testCase.variables);

      for (const expected of testCase.expected) {
        expect([testCase.label, expected, html.includes(expected)]).toEqual([
          testCase.label,
          expected,
          true,
        ]);
      }
    });
  }
});

describe("the acknowledge page's View Incident button", () => {
  /*
   * https://github.com/OneUptime/oneuptime/issues/6706: the page had no way
   * to the incident itself. It now has one, under Acknowledge.
   */
  const VIEW_LINK: Record<string, unknown> = {
    viewDetailsText: "View Incident",
    viewDetailsUrl: "https://oneuptime.example.com/dashboard/1/incidents/2",
  };

  /*
   * The <a> - or, for Acknowledge, the <button> of its form - a data-testid
   * names, as rendered.
   */
  const anchor: (html: string, testId: string) => string = (
    html: string,
    testId: string,
  ): string => {
    const at: number = html.indexOf(`data-testid="${testId}"`);

    if (at < 0) {
      return "";
    }

    const anchorStart: number = html.lastIndexOf("<a ", at);
    const buttonStart: number = html.lastIndexOf("<button ", at);
    const isButton: boolean = buttonStart > anchorStart;
    const close: string = isButton ? "</button>" : "</a>";

    return html.slice(
      isButton ? buttonStart : anchorStart,
      html.indexOf(close, at) + close.length,
    );
  };

  test("links the record, under the Acknowledge button", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
      ...VIEW_LINK,
    });

    const link: string = anchor(html, "view-details");

    expect(link).toContain(
      'href="https://oneuptime.example.com/dashboard/1/incidents/2"',
    );
    expect(link).toContain("View Incident");
    expect(html.indexOf('data-testid="acknowledge"')).toBeGreaterThan(-1);
    expect(html.indexOf('data-testid="view-details"')).toBeGreaterThan(
      html.indexOf('data-testid="acknowledge"'),
    );
  });

  test("sits above Can't take it? Escalate: the record's own two actions stay together", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...VIEW_LINK,
      passOn: {
        lead: "Can't take it?",
        explanation: "This will immediately page Level 2.",
        buttonText: "Escalate",
        formUrl: "https://oneuptime.example.com/api/pass-on/1",
        tokenParam: "token",
        token: "abc",
      },
    });

    expect(html.indexOf('data-testid="view-details"')).toBeLessThan(
      html.indexOf('data-testid="pass-on"'),
    );
  });

  test("is a quiet button: Acknowledge stays the one that stands out", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...VIEW_LINK,
    });

    const view: string = anchor(html, "view-details");
    const acknowledge: string = anchor(html, "acknowledge");

    expect(acknowledge).toContain("bg-yellow-600");
    expect(view).not.toContain("bg-yellow-600");
    expect(view).toContain("bg-white dark:bg-slate-800");
    expect(view).toContain("border-gray-300 dark:border-slate-600");
  });

  test("is left out without a link: a notification that points at nothing", () => {
    for (const variables of [
      ACKNOWLEDGE_BASE,
      {
        ...ACKNOWLEDGE_BASE,
        viewDetailsText: "View Alert",
        viewDetailsUrl: "",
      },
    ]) {
      const html: string = render(ACKNOWLEDGE_VIEW, variables);

      expect(html).not.toContain('data-testid="view-details"');
      // The page still does what it is for.
      expect(anchor(html, "acknowledge")).toContain("Acknowledge Alert");
    }
  });

  test("escapes what it is handed", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      viewDetailsText: "<b>View</b>",
      viewDetailsUrl: 'https://oneuptime.example.com/x" onclick="alert(1)',
    });

    expect(html).not.toContain("<b>View</b>");
    expect(html).toContain("&lt;b&gt;View&lt;/b&gt;");
    expect(html).not.toContain('onclick="alert(1)"');
  });

  test("an observer's page has it too, under I've seen it", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      title: "I've seen it - CPU above 90% on prod-web-1",
      acknowledgeText: "I've seen it",
      viewDetailsText: "View Alert",
      viewDetailsUrl: "https://oneuptime.example.com/dashboard/1/alerts/2",
    });

    expect(anchor(html, "acknowledge")).toContain("I&#39;ve seen it");
    expect(anchor(html, "view-details")).toContain("View Alert");
  });
});

describe("the page once it no longer offers Acknowledge", () => {
  /*
   * What the acknowledge page draws once the page is over - a colleague
   * acknowledged it, the person answered another message, it was resolved
   * (OnCallAcknowledgePage) - in ViewMessage.ejs: why, under a check, what it
   * is about, and View Incident. No Acknowledge.
   */
  const ANSWERED: Record<string, unknown> = {
    title: "Already acknowledged - CPU above 90% on prod-web-1",
    message: "Alert ALT-42 was already acknowledged by Ana Lopez.",
    statusIcon: "check",
    viewDetailsText: "View Alert",
    viewDetailsUrl: "https://oneuptime.example.com/dashboard/1/alerts/2",
    ...ALERT_CONTEXT,
  };

  test("says who took it, with what it is about and the button that opens it", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, ANSWERED);

    expect(html).toContain(
      "Already acknowledged - CPU above 90% on prod-web-1",
    );
    expect(html).toContain(
      "Alert ALT-42 was already acknowledged by Ana Lopez.",
    );
    expect(html).toContain("Acme Production");
    expect(html).toContain('data-testid="view-details"');
    expect(html).toContain(
      'href="https://oneuptime.example.com/dashboard/1/alerts/2"',
    );
    expect(html).not.toContain("/acknowledge/");
    expect(html).not.toContain('data-testid="acknowledge"');
  });

  test("draws a check beside the heading: nothing is asked of the person", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, ANSWERED);

    expect(html).toContain('data-testid="status-check"');
    expect(html.indexOf('data-testid="status-check"')).toBeLessThan(
      html.indexOf('id="message-heading"'),
    );
  });

  test("the check is green in either theme", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, ANSWERED);
    const at: number = html.indexOf('data-testid="status-check"');
    const check: string = html.slice(
      html.lastIndexOf("<span", at),
      html.indexOf("</span>", at),
    );

    expect(check).toContain("bg-green-100 dark:bg-green-400/10");
    expect(check).toContain("text-green-600 dark:text-green-400");
    expect(check).toContain('aria-hidden="true"');
  });

  test("draws no check for a message that did not ask for one", () => {
    for (const statusIcon of [undefined, "", "warning"]) {
      const html: string = render(VIEW_MESSAGE_VIEW, {
        ...ANSWERED,
        statusIcon: statusIcon,
      });

      expect([statusIcon, html.includes('data-testid="status-check"')]).toEqual(
        [statusIcon, false],
      );
    }
  });

  test("a message from before still renders as it did, with its button", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, {
      title: "Incident escalated - Checkout is down",
      message: "This immediately paged Level 2.",
      viewDetailsText: "View Incident",
      viewDetailsUrl: "https://oneuptime.example.com/dashboard/1/incidents/2",
    });

    expect(html).not.toContain('data-testid="status-check"');
    expect(html).toContain("Incident escalated - Checkout is down");
    expect(html).toContain('data-testid="view-details"');
  });

  test("leaves the button out without a link to a record", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, {
      ...ANSWERED,
      viewDetailsUrl: "",
    });

    expect(html).not.toContain('data-testid="view-details"');
    expect(html).toContain(
      "Alert ALT-42 was already acknowledged by Ana Lopez.",
    );
  });

  test("escapes the sentence: a name is whatever its person chose", () => {
    const html: string = render(VIEW_MESSAGE_VIEW, {
      ...ANSWERED,
      message: "Alert ALT-42 was already acknowledged by <script>x</script>.",
    });

    expect(html).not.toContain("<script>x</script>");
    expect(html).toContain("&lt;script&gt;x&lt;/script&gt;");
  });
});

/*
 * ACKNOWLEDGE IS A FORM, NOT A LINK (#10025). Mail scanners - Outlook Safe
 * Links and the like - and chat link unfurlers open every link in a
 * message, and some follow the links on the page it opens: a link that
 * acknowledged on a GET took a page nobody had seen, and paging stopped.
 * The button posts, with the page's token in the form, which only the
 * person's own press sends.
 */
describe("the acknowledge page's button", () => {
  const TOKEN: string =
    "eyJhbGciOiJIUzI1NiJ9.eyJwdXJwb3NlIjoib24tY2FsbC1wYWdlIn0.sig";

  const formOf: (html: string) => string = (html: string): string => {
    const start: number = html.indexOf("<form");

    return start < 0 ? "" : html.slice(start, html.indexOf("</form>", start));
  };

  test("is a form that posts, and no link a scanner could follow acknowledges anything", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      ...ALERT_CONTEXT,
      pageTokenParam: "pageToken",
      pageToken: TOKEN,
    });
    const form: string = formOf(html);

    expect(form).toContain(
      '<form method="POST" action="https://oneuptime.example.com/api/user-on-call-log-timeline/acknowledge/1">',
    );
    expect(form).toContain('<button type="submit" data-testid="acknowledge"');
    expect(form).toContain("Acknowledge Alert");
    expect(html).not.toContain('href="https://oneuptime.example.com/api/');
  });

  test("sends the page's token, hidden in the form - not in the address", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      pageTokenParam: "pageToken",
      pageToken: TOKEN,
    });

    expect(formOf(html)).toContain(
      `<input type="hidden" name="pageToken" value="${TOKEN}">`,
    );
    expect(html).not.toContain(`acknowledge/1?`);
  });

  test("a link sent before links carried a token sends none", () => {
    for (const variables of [
      { ...ACKNOWLEDGE_BASE, pageTokenParam: "pageToken", pageToken: "" },
      // A page drawn from the locals it always took.
      ACKNOWLEDGE_BASE,
    ]) {
      const form: string = formOf(render(ACKNOWLEDGE_VIEW, variables));

      expect(form).toContain('data-testid="acknowledge"');
      expect(form).not.toContain('type="hidden"');
    }
  });

  test("stays the page's yellow button, one tap away on a phone", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      pageTokenParam: "pageToken",
      pageToken: TOKEN,
    });
    const form: string = formOf(html);
    const button: string = form.slice(form.indexOf("<button"));

    expect(button).toContain("w-full");
    expect(button).toContain("bg-yellow-600");
    expect(button).toContain("text-white");
  });

  test("escapes the token and the address it is handed", () => {
    const html: string = render(ACKNOWLEDGE_VIEW, {
      ...ACKNOWLEDGE_BASE,
      acknowledgeUrl: 'https://oneuptime.example.com/x" onsubmit="alert(1)',
      pageTokenParam: "pageToken",
      pageToken: '"><script>alert(1)</script>',
    });

    expect(html).not.toContain("<script>alert(1)</script>");
    expect(html).not.toContain('onsubmit="alert(1)"');
    expect(html).toContain("&lt;script&gt;");
  });

  test("sets no-referrer before any subresource link or script so pageToken never leaks in Referer headers", () => {
    const passOnView: string = path.join(
      REPOSITORY_ROOT,
      "Common",
      "Server",
      "Views",
      "PassOnUserOnCallNotification.ejs",
    );

    const views: Array<[string, string, Record<string, unknown>]> = [
      [
        "acknowledge page",
        ACKNOWLEDGE_VIEW,
        { ...ACKNOWLEDGE_BASE, pageTokenParam: "pageToken", pageToken: TOKEN },
      ],
      [
        "pass-on page",
        passOnView,
        {
          title: "Escalate Incident",
          message: "Pass this page on?",
          passOnFormUrl: "https://oneuptime.example.com/api/pass-on/1",
          pageTokenParam: "pageToken",
          pageToken: TOKEN,
          passOnText: "Escalate",
          acknowledgeUrl: "https://oneuptime.example.com/api/acknowledge/1",
          acknowledgeText: "Acknowledge instead",
        },
      ],
      [
        "message page",
        VIEW_MESSAGE_VIEW,
        {
          title: "Incident acknowledged",
          message: "Already acknowledged.",
        },
      ],
    ];

    for (const [label, viewPath, variables] of views) {
      const html: string = render(viewPath, variables);
      const referrerMetaIndex: number = html.indexOf(
        '<meta name="referrer" content="no-referrer" />',
      );
      const firstLinkIndex: number = html.indexOf("<link");
      const firstScriptIndex: number = html.indexOf("<script");

      expect([label, referrerMetaIndex >= 0]).toEqual([label, true]);
      expect(referrerMetaIndex).toBeLessThan(firstLinkIndex);
      expect(referrerMetaIndex).toBeLessThan(firstScriptIndex);
    }
  });
});
