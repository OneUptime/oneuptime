import { BASE_URL } from "../../../Config";
import { APIResponse, Page, expect, Locator } from "@playwright/test";
import URL from "Common/Types/API/URL";
import { gotoProjectPage } from "./ProductOnboarding";
import { ApiResult, sendWithRetry } from "./ApiRequest";

/*
 * Helpers for the monitor-creation e2e spec (CreateMonitors.spec.ts).
 *
 * The dashboard "Create Monitor" form (#create-monitor-form) is a multi-step
 * ModelForm:
 *   1. monitor-info  — "What to Monitor": the monitorType picker first (six
 *                      common types, the rest behind "More monitor types" or
 *                      its search box; a picked type shrinks to one line with
 *                      Change), then where it is for a type whose check is of
 *                      one address (#7463: a Website's or an API's URL, a
 *                      host, an IP address, a Port monitor's host and port, an
 *                      NTP server), then the name - which the address fills in
 *                      - then the optional description and labels folded
 *                      under More fields at the end of the step (the one step
 *                      every monitor type walks)
 *   2. criteria      — per-monitor-type config form (skipped for Manual): a
 *                      type of one address says what it checks under Monitor
 *                      Target; the others ask where to look here. A default
 *                      offline/online criteria pair is pre-populated, each
 *                      folded to its one-line header, so only the
 *                      type-specific config fields need filling.
 *   3. interval      — monitoring interval Dropdown (only for probeable types)
 *
 * Every step but the last shows a plain Next (#create-monitor-form-next-button,
 * test id form-next-button); Create Monitor (test id "Create Monitor") is on
 * the last step the type shows only - What to Monitor for a Manual monitor,
 * Criteria for a type without probes, Probes & Interval otherwise. The
 * recipes walk with Next (clickNext) and create on that last step.
 */

export interface MonitorTypeRecipe {
  // Human label used in the test title.
  label: string;
  /*
   * The card-select-option-<value> suffix — the MonitorType enum *value*
   * (e.g. "SSL Certificate", "Docker Swarm", "IoT Device").
   */
  cardValue: string;
  // true for probeable types that show the extra interval step.
  hasInterval: boolean;
  /*
   * Which interval to pick on that step. Defaults to the catalog spec's
   * "Every 5 Minutes"; a spec that has to WAIT for a probe to re-evaluate the
   * monitor should ask for "Every Minute" instead, so its deadline is several
   * checks wide rather than exactly one.
   */
  intervalLabel?: string | undefined;
  /*
   * true for monitor types that skip criteria and interval: What to Monitor
   * is then their only step, and the create happens there.
   */
  skipsCriteria?: boolean;
  /*
   * Where a type whose check is of one address checks - a URL, a host, an
   * IP address, an NTP server - and a Port monitor's port: asked with the
   * type on What to Monitor (#7463), before the name it fills in.
   */
  address?: string | undefined;
  port?: string | undefined;
  /*
   * Fills the criteria step's required fields. Omit for types whose defaults
   * already satisfy validation (Manual, telemetry types, ...).
   */
  fillCriteria?: (data: { page: Page }) => Promise<void>;
}

const monitorCreateFormSelector: string = "#create-monitor-form";
const monitorNameInputSelector: string =
  "#create-monitor-form input[placeholder='Monitor Name']";
const submitButtonTestId: string = "Create Monitor";

const cardSelectSearchTestId: string = "card-select-search";
const cardSelectSummaryTestId: string = "card-select-summary";
const cardSelectChangeTestId: string = "card-select-change";

/*
 * Walks the create form one step on with its Next, which every step but the
 * last shows instead of Create Monitor. Never creates.
 */
export const clickNext: (data: { page: Page }) => Promise<void> = async (data: {
  page: Page;
}): Promise<void> => {
  await data.page
    .locator(monitorCreateFormSelector)
    .getByRole("button", { name: "Next", exact: true })
    .click();
};

/*
 * The picker is on screen once its search box, its first card or - for a
 * type already chosen - its summary is: they render in the same pass, so
 * whichever comes first in the DOM answers "the picker is up". Waiting on the
 * surrounding form is not enough - the picker can still be a render away, and
 * asking whether it is searchable before it exists answers "no" and silently
 * skips the search.
 */
const cardSelectReadySelector: string = `[data-testid="${cardSelectSearchTestId}"], [data-testid^="card-select-option-"], [data-testid="${cardSelectSummaryTestId}"]`;

/*
 * Picks a monitor type on any page that offers the monitor type catalog
 * (Create Monitor, Monitor Templates, Monitor Template View).
 *
 * Those pickers open on the six common types only (Website, API, Ping, Port,
 * SSL Certificate, Incoming Request). Every other type — Manual, the
 * telemetry types, the infrastructure types — has no
 * card-select-option-<value> element at all until "More monitor types" is
 * pressed or the search box finds it, so a plain getByTestId waits out its
 * whole timeout against markup that was never rendered.
 *
 * Typing into the picker's search box is the way through: a search runs over
 * the whole catalog and renders every match. It is also what a user does, so
 * the spec drives the picker the way the picker is meant to be driven instead
 * of reaching past its own UI.
 *
 * A type already chosen (a template, a deep link, or an earlier pick) shows
 * as one line with a Change button instead of the catalog: the requested type
 * is left as it is, and any other type is changed through Change.
 *
 * The MonitorType enum value is always a safe search term. Search lowercases
 * what is typed, splits it on whitespace and requires every word somewhere
 * across the card's title, description, category heading and keywords — and
 * the value is the card's title for every type the catalog offers except
 * Docker and Podman, where it is the first word of it ("Docker Container").
 * Common/Tests/App/Dashboard/MonitorTypePicker.test.tsx holds every type to
 * that.
 */
type SelectMonitorTypeFunction = (data: {
  page: Page;
  cardValue: string;
}) => Promise<void>;

export const selectMonitorTypeCard: SelectMonitorTypeFunction = async (data: {
  page: Page;
  cardValue: string;
}): Promise<void> => {
  const page: Page = data.page;

  await page
    .locator(cardSelectReadySelector)
    .first()
    .waitFor({ state: "visible", timeout: 30000 });

  const summary: Locator = page.getByTestId(cardSelectSummaryTestId);

  if ((await summary.count()) > 0) {
    if (
      (await summary.first().getAttribute("data-card-select-value")) ===
      data.cardValue
    ) {
      return;
    }

    await page.getByTestId(cardSelectChangeTestId).first().click();
  }

  const search: Locator = page.getByTestId(cardSelectSearchTestId);

  // A picker with a handful of cards does not opt into the search box.
  if ((await search.count()) > 0) {
    await search.first().fill(data.cardValue);
  }

  const card: Locator = page.getByTestId(
    `card-select-option-${data.cardValue}`,
  );
  await expect(card).toBeVisible({ timeout: 30000 });
  await card.click();

  // The picker shrinks to the type picked: proof the pick landed.
  await expect(page.getByTestId(cardSelectSummaryTestId)).toHaveAttribute(
    "data-card-select-value",
    data.cardValue,
    { timeout: 30000 },
  );
};

/*
 * Matches a monitor id (a uuid) in the view-monitor URL.
 *
 * It has to be the full uuid shape rather than a loose `[a-f0-9-]+`: the form
 * lives at /monitors/create, and "create" starts with "c" — a valid
 * `[a-f0-9-]` run — so a loose pattern matches /monitors/create too. That makes
 * the "we navigated to the monitor" assertion pass while still sitting on the
 * form, and (worse) makes the extracted id the literal string "c", which then
 * blows up downstream as `PUT /api/monitor/c -> Invalid ID format`. The strict
 * pattern is what forces createMonitor to actually prove a monitor was created.
 */
const uuidPattern: string =
  "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";

const monitorIdInUrlRegex: RegExp = new RegExp(
  `/monitors/(${uuidPattern})`,
  "i",
);

type MonitorViewUrlRegexFunction = (projectId: string) => RegExp;

const monitorViewUrlRegex: MonitorViewUrlRegexFunction = (
  projectId: string,
): RegExp => {
  return new RegExp(`/dashboard/${projectId}/monitors/${uuidPattern}`, "i");
};

/*
 * Clicks the final "Create Monitor" submit and waits for the wizard to land on
 * the monitor view page, retrying the click until it does or a deadline passes.
 *
 * Creation intermittently stalls on /monitors/create — the final submit can
 * fire a beat before the form is ready to accept it, so nothing happens and
 * the wizard just sits there. That flake showed up across environments (a
 * website monitor in MonitorIncidentOnCall, Manual/Port in the billing job).
 * A single click plus a passive assertion turns that into a hard failure; a
 * bounded re-click loop lets the transient heal itself. Re-clicking is safe:
 * if the first click already created the monitor we have navigated away (the
 * form is gone, so there is nothing to click and the URL check returns), and
 * if it did not, no monitor exists yet so the retry creates exactly one.
 */
export const clickCreateUntilMonitorView: (data: {
  page: Page;
  projectId: string;
}) => Promise<void> = async (data: {
  page: Page;
  projectId: string;
}): Promise<void> => {
  const target: RegExp = monitorViewUrlRegex(data.projectId);
  const deadlineMs: number = Date.now() + 90000;

  while (Date.now() < deadlineMs) {
    if (target.test(data.page.url())) {
      return;
    }

    // Only click while the create form is still on screen (not mid-navigation).
    const formVisible: boolean = await data.page
      .locator(monitorCreateFormSelector)
      .isVisible()
      .catch(() => {
        return false;
      });

    if (formVisible) {
      await data.page
        .getByTestId(submitButtonTestId)
        .click({ timeout: 10000 })
        .catch(() => {
          // Button may have detached as navigation began; the URL check decides.
        });
    }

    try {
      await data.page.waitForURL(target, { timeout: 12000 });
      return;
    } catch {
      // Still on the form — loop and try the submit again.
    }
  }

  // One last assertion so a genuine failure reports with a clear message.
  await expect(data.page).toHaveURL(target, { timeout: 5000 });
};

/*
 * Selects the "Every 5 Minutes" monitoring interval on the interval step.
 * 5 minutes is available for every probeable type (the every-1/2-minute
 * options are filtered out for SSL / Synthetic / Custom-code monitors).
 */
const selectMonitoringInterval: (data: {
  page: Page;
  intervalLabel?: string | undefined;
}) => Promise<void> = async (data: {
  page: Page;
  intervalLabel?: string | undefined;
}): Promise<void> => {
  const combo: Locator = data.page.getByRole("combobox", {
    name: "Monitoring Interval",
  });
  await combo.waitFor({ state: "visible", timeout: 30000 });
  await combo.click();
  await data.page
    .getByRole("option", {
      name: data.intervalLabel || "Every 5 Minutes",
      exact: true,
    })
    .click();
};

/*
 * Fills where a type whose check is of one address checks, and a Port
 * monitor's port, on What to Monitor: right after the type, before the name
 * it fills in (#7463).
 */
export const fillMonitorAddress: (data: {
  page: Page;
  address: string;
  port?: string | undefined;
}) => Promise<void> = async (data: {
  page: Page;
  address: string;
  port?: string | undefined;
}): Promise<void> => {
  const form: Locator = data.page.locator(monitorCreateFormSelector);
  const input: Locator = form.getByTestId("monitor-address-input");
  await input.waitFor({ state: "visible", timeout: 30000 });
  await input.fill(data.address);

  if (data.port !== undefined) {
    const port: Locator = form.getByRole("textbox", { name: /^Port/ });
    await port.waitFor({ state: "visible", timeout: 30000 });
    await port.fill(data.port);
  }
};

/*
 * Selects zero or more monitor labels on What to Monitor, where they fold under
 * More fields, beside the description, at the end of the step. Opening the
 * section and waiting for the combobox even when no labels are requested
 * makes every create recipe prove the field is reachable on the step every
 * monitor type walks.
 */
export const selectMonitorLabels: (data: {
  page: Page;
  labelNames?: Array<string> | undefined;
}) => Promise<void> = async (data: {
  page: Page;
  labelNames?: Array<string> | undefined;
}): Promise<void> => {
  const form: Locator = data.page.locator(monitorCreateFormSelector);
  /*
   * The section's header is a button named by its title alone: what it
   * lists while folded - Labels, and how many a template's labels bring -
   * describes the button, outside its name.
   */
  const advanced: Locator = form.getByRole("button", {
    name: "More fields",
    exact: true,
  });
  await advanced.waitFor({ state: "visible", timeout: 30000 });

  if ((await advanced.getAttribute("aria-expanded")) !== "true") {
    await advanced.click();
  }

  await expect(advanced).toHaveAttribute("aria-expanded", "true");

  /*
   * Anchored prefix, not an exact match: Labels is an optional field, and
   * FieldLabel renders "(Optional)" inside the very <label> the combobox is
   * aria-labelledby, so its accessible name is "Labels (Optional)". Anchoring
   * still keeps this from matching some other combobox that merely ends in
   * "Labels", and it keeps working if the field ever becomes required.
   */
  const combo: Locator = form.getByRole("combobox", { name: /^Labels\b/ });
  await combo.waitFor({ state: "visible", timeout: 30000 });

  for (const labelName of data.labelNames || []) {
    await combo.click();
    await combo.fill(labelName);
    await data.page
      .getByRole("option", { name: labelName, exact: true })
      .click({ timeout: 30000 });
    await expect(
      data.page.getByRole("button", { name: `Remove ${labelName}` }),
    ).toBeVisible({ timeout: 30000 });
  }

  /*
   * EntityDropdown's multi-select menu stays open after a selection and can
   * cover the submit button. A mousedown outside it closes only the dropdown.
   */
  await data.page.locator(monitorCreateFormSelector).dispatchEvent("mousedown");
  await expect(data.page.getByTestId("entity-dropdown-menu")).toHaveCount(0);
};

/*
 * Waits for the criteria step to finish loading before it is submitted.
 *
 * The criteria step's MonitorSteps component fetches monitor statuses,
 * severities, incident roles and probes and only then populates the default
 * monitorSteps. Until that resolves the form value is empty and submitting
 * fails validation ("Monitor Steps is required"), leaving the wizard on the
 * criteria step so the create never happens. A fixed sleep raced this load and
 * made the whole suite flaky under CI load.
 *
 * The "Criteria" card - or, for a Logs, Traces, Exceptions or
 * Metrics monitor, whose criteria are set up as one rule, its "When to
 * alert" card - is rendered by MonitorStep only after the defaults have
 * loaded, so its visibility is an unambiguous ready signal — unlike the
 * async loader, which briefly is absent on the very first render before the
 * fetch flips it on.
 */
export const waitForCriteriaStepReady: (data: {
  page: Page;
}) => Promise<void> = async (data: { page: Page }): Promise<void> => {
  await data.page
    .getByTestId("card-details-heading")
    .getByText("Criteria", { exact: true })
    .or(data.page.getByText("When to alert", { exact: true }))
    .first()
    .waitFor({ state: "visible", timeout: 60000 });
};

/*
 * Navigates to the create-monitor page and creates a monitor following the
 * recipe, then asserts we land on the monitor view page. Returns the created
 * monitor id.
 */
type CreateMonitorFunction = (data: {
  page: Page;
  projectId: string;
  monitorName: string;
  recipe: MonitorTypeRecipe;
  labelNames?: Array<string> | undefined;
}) => Promise<string>;

export const createMonitor: CreateMonitorFunction = async (data: {
  page: Page;
  projectId: string;
  monitorName: string;
  recipe: MonitorTypeRecipe;
  labelNames?: Array<string> | undefined;
}): Promise<string> => {
  const page: Page = data.page;

  const monitorCreateUrl: string = URL.fromString(BASE_URL.toString())
    .addRoute(`/dashboard/${data.projectId}/monitors/create`)
    .toString();

  await gotoProjectPage({
    page,
    projectId: data.projectId,
    url: monitorCreateUrl,
    ready: page.locator(monitorCreateFormSelector),
  });

  /*
   * Step 1: what to monitor, where it is, then the name - over the one the
   * address filled in - and the labels under More fields at its end, in the
   * order the step asks.
   */
  await selectMonitorTypeCard({ page, cardValue: data.recipe.cardValue });

  if (data.recipe.address) {
    await fillMonitorAddress({
      page,
      address: data.recipe.address,
      port: data.recipe.port,
    });
  }

  await page.locator(monitorNameInputSelector).fill(data.monitorName);
  await selectMonitorLabels({ page, labelNames: data.labelNames });

  if (!data.recipe.skipsCriteria) {
    await clickNext({ page });

    // Wait for the criteria step's async defaults, then fill any required data.
    await waitForCriteriaStepReady({ page });
    if (data.recipe.fillCriteria) {
      await data.recipe.fillCriteria({ page });
    }

    if (data.recipe.hasInterval) {
      // Advance to Probes & Interval, the last step, and choose an interval.
      await clickNext({ page });
      await selectMonitoringInterval({
        page,
        intervalLabel: data.recipe.intervalLabel,
      });
    }
  }

  // Create on the last step this monitor type shows.
  await clickCreateUntilMonitorView({ page, projectId: data.projectId });

  const match: RegExpMatchArray | null = page.url().match(monitorIdInUrlRegex);
  return match ? match[1]! : "";
};

/*
 * Fills the CodeEditor used by the Synthetic / Custom-JavaScript step forms.
 * The editor is a textarea, so fill() sets exactly this code and fires the
 * input event that writes it into the monitor step's customCode.
 */
export const fillCodeEditor: (data: {
  page: Page;
  code: string;
}) => Promise<void> = async (data: {
  page: Page;
  code: string;
}): Promise<void> => {
  const editor: Locator = data.page
    .locator(`${monitorCreateFormSelector} [data-code-type="javascript"]`)
    .getByTestId("code-editor-input")
    .first();
  await editor.waitFor({ state: "visible", timeout: 30000 });
  await editor.fill(data.code);
};

/*
 * Fills a criteria-step input by its placeholder (used by the DNS / DNSSEC /
 * Domain / SNMP / ExternalStatusPage step forms, which expose placeholders).
 */
export const fillByPlaceholder: (data: {
  page: Page;
  placeholder: string | RegExp;
  value: string;
}) => Promise<void> = async (data: {
  page: Page;
  placeholder: string | RegExp;
  value: string;
}): Promise<void> => {
  const input: Locator = data.page.getByPlaceholder(data.placeholder).first();
  await input.waitFor({ state: "visible", timeout: 30000 });
  await input.fill(data.value);
};

/*
 * Infrastructure monitor types (Kubernetes / Docker / Host / Podman /
 * Docker Swarm / Proxmox / VMware / Ceph / IoT Device) can only be created once an
 * infrastructure entity exists — the criteria step picks it from a dropdown.
 * These entities are normal CRUD models a project owner can create directly,
 * so we seed one via the API (far more reliable than waiting for OTLP-derived
 * auto-discovery) and then drive the form: pick the entity + a Quick Setup
 * template.
 */
export interface InfraMonitorRecipe {
  // Human label used in the test title.
  label: string;
  // card-select-option-<value> suffix (MonitorType enum value).
  cardValue: string;
  // CRUD API path for the entity, e.g. "/api/ceph-cluster".
  apiPath: string;
  /*
   * Identifier column the model requires in addition to name
   * (clusterIdentifier for Kubernetes, hostIdentifier for Docker/Host/Podman).
   * Omitted for the name-keyed clusters (Docker Swarm / Proxmox / VMware /
   * Ceph / IoT).
   */
  identifierField?: string;
  // A Quick Setup template name to select (matched as a substring).
  templateName: string | RegExp;
}

/*
 * Seeds one infrastructure entity via the CRUD API using the authenticated
 * browser session (page.request shares the login cookies). Returns the entity
 * name, which is also the dropdown label on the monitor form.
 */
type SeedInfraEntityFunction = (data: {
  page: Page;
  projectId: string;
  recipe: InfraMonitorRecipe;
}) => Promise<string>;

export const seedInfraEntity: SeedInfraEntityFunction = async (data: {
  page: Page;
  projectId: string;
  recipe: InfraMonitorRecipe;
}): Promise<string> => {
  const entityName: string = `e2e-${data.recipe.cardValue
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")}-${Math.floor(Math.random() * 1e9).toString(
    36,
  )}`;

  const apiUrl: string = URL.fromString(BASE_URL.toString())
    .addRoute(data.recipe.apiPath)
    .toString();

  const entityData: { [key: string]: string } = {
    name: entityName,
    projectId: data.projectId,
  };
  if (data.recipe.identifierField) {
    entityData[data.recipe.identifierField] = entityName;
  }

  const result: ApiResult = await sendWithRetry({
    send: (): Promise<APIResponse> => {
      return data.page.request.post(apiUrl, {
        headers: {
          "content-type": "application/json",
          tenantid: data.projectId,
        },
        data: { data: entityData },
      });
    },
  });
  expect(
    result.ok,
    `Seed ${data.recipe.label} entity failed: ${result.status} ${result.text}`,
  ).toBe(true);

  return entityName;
};

/*
 * Seeds an infra entity, then creates an infrastructure monitor for it by
 * picking the entity from the dropdown and selecting a Quick Setup template.
 * Asserts navigation to the monitor view page and returns the monitor id.
 */
type CreateInfraMonitorFunction = (data: {
  page: Page;
  projectId: string;
  monitorName: string;
  recipe: InfraMonitorRecipe;
}) => Promise<string>;

export const createInfraMonitor: CreateInfraMonitorFunction = async (data: {
  page: Page;
  projectId: string;
  monitorName: string;
  recipe: InfraMonitorRecipe;
}): Promise<string> => {
  const page: Page = data.page;

  const entityName: string = await seedInfraEntity({
    page,
    projectId: data.projectId,
    recipe: data.recipe,
  });

  const monitorCreateUrl: string = URL.fromString(BASE_URL.toString())
    .addRoute(`/dashboard/${data.projectId}/monitors/create`)
    .toString();
  await gotoProjectPage({
    page,
    projectId: data.projectId,
    url: monitorCreateUrl,
    ready: page.locator(monitorCreateFormSelector),
  });

  // Step 1: what to monitor, then the name; the labels wait under More fields.
  await selectMonitorTypeCard({ page, cardValue: data.recipe.cardValue });
  await page.locator(monitorNameInputSelector).fill(data.monitorName);
  await selectMonitorLabels({ page });
  await clickNext({ page });

  /*
   * Criteria step: pick the seeded entity from the first dropdown. The part
   * that asks for it, with the alert template, is loaded on its own; until it
   * is there, the first dropdown is a rule's "Measured as" below it.
   */
  await page
    .getByTestId("alert-template-change")
    .waitFor({ state: "visible", timeout: 60000 });
  await page.waitForTimeout(1500);
  const entityDropdown: Locator = page
    .locator(monitorCreateFormSelector)
    .getByRole("combobox")
    .first();
  await entityDropdown.waitFor({ state: "visible", timeout: 30000 });
  await entityDropdown.click();
  await page
    .getByRole("option", { name: entityName, exact: true })
    .first()
    .click();
  await page.waitForTimeout(1000);

  /*
   * Pick a Quick Setup template so the monitor step is fully configured.
   * A new monitor starts on its type's default alert (Stopped Reporting,
   * or Device Offline for IoT), folded under "What to alert on"; Change
   * opens the list. Templates are radio rows in the "Alert templates"
   * group since #4979 (AlertTemplatePicker), not buttons; the monitor type
   * cards are radios too, so the pick is held to that group. Once picked,
   * the list folds into the chosen template.
   */
  await page.getByTestId("alert-template-change").click();
  await page
    .getByRole("radiogroup", { name: "Alert templates" })
    .getByRole("radio", { name: data.recipe.templateName })
    .first()
    .click();
  await page
    .getByTestId("alert-template-picked")
    .waitFor({ state: "visible", timeout: 30000 });
  await page.waitForTimeout(1500);

  // Criteria is the last step these types show: create from it.
  await clickCreateUntilMonitorView({ page, projectId: data.projectId });

  const match: RegExpMatchArray | null = page.url().match(monitorIdInUrlRegex);
  return match ? match[1]! : "";
};
