import { BASE_URL, IS_BILLING_ENABLED } from "../../Config";
import { Browser, Locator, Page, expect, test } from "@playwright/test";
import URL from "Common/Types/API/URL";
import Faker from "Common/Utils/Faker";
import {
  registerAndCreateProject,
  gotoProjectPage,
} from "./Helpers/ProductOnboarding";

/*
 * The invite form could not be filled in.
 *
 * Type a valid address into "Invite New User" and the email vanished from the
 * box; keep typing and characters disappeared as they were entered. Two
 * separate defects, both in Common's form stack, both only reachable through a
 * form like this one - the Email field reports every keystroke back to the page
 * so it can look up whether that address already has an account, and the page
 * re-renders when it answers:
 *
 *   - ModelForm returned a <Loader/> in place of the form while it refreshed
 *     the Team dropdown's options, which unmounted the form and threw away
 *     everything typed into it.
 *   - Input mirrored its React state into the DOM one render late, so a
 *     keystroke landing in that window was overwritten by the previous value.
 *
 * Common/Tests/UI/Components/Forms/ModelFormPreservesUserInput.test.tsx pins
 * both mechanisms directly. This walks the flow the reporter walked, through
 * the real app, because that is the only place the whole chain - dashboard
 * page, real Team list request, real account-lookup request - is present at
 * once.
 */

type UsersPageUrlFunction = (projectId: string) => string;

const usersPageUrl: UsersPageUrlFunction = (projectId: string): string => {
  return URL.fromString(BASE_URL.toString())
    .addRoute(`/dashboard/${projectId}/users`)
    .toString();
};

const EMAIL_PLACEHOLDER: string = "member@company.com";

/*
 * Inviting is plan-gated when billing is on: the Free plan holds exactly one
 * member, and the owner who signed up already fills it, so TeamMemberService
 * refuses every invitation into a Free project with "You have reached the user
 * limit for the free plan". That is the product working - this spec needs a
 * project that is allowed a second member, the way the other plan-gated specs
 * ask for one. Self-hosted runs have no plans, which is why only SaaS failed.
 */
const PREFERRED_PLAN_NAME: string = "Growth";

interface SharedContext {
  page: Page;
  projectId: string;
}

test.describe("Invite user", () => {
  const ctx: SharedContext = {
    page: undefined as unknown as Page,
    projectId: "",
  };

  test.beforeAll(async ({ browser }: { browser: Browser }) => {
    test.setTimeout(300000);
    ctx.page = await browser.newPage();
    ctx.projectId = await registerAndCreateProject({
      page: ctx.page,
      projectNamePrefix: "E2E Invite User Project",
      preferredPlanName: IS_BILLING_ENABLED ? PREFERRED_PLAN_NAME : undefined,
    });
  });

  test.afterAll(async () => {
    await ctx.page.close();
  });

  type OpenInviteModalFunction = () => Promise<Locator>;

  const openInviteModal: OpenInviteModalFunction =
    async (): Promise<Locator> => {
      const page: Page = ctx.page;

      /*
       * exact, because getByRole matches an accessible name by substring and
       * this project is called "E2E Invite User Project ...". The header's
       * project switcher therefore matches "Invite User" too, and which of the
       * two the locator resolved to came down to whether the page body had
       * rendered yet - when it had not, this clicked the switcher, opened its
       * dropdown, and then waited out the test for a modal that was never
       * going to appear.
       */
      const inviteButton: Locator = page.getByRole("button", {
        name: "Invite User",
        exact: true,
      });

      await gotoProjectPage({
        page,
        projectId: ctx.projectId,
        url: usersPageUrl(ctx.projectId),
        ready: inviteButton,
      });

      await inviteButton.click();
      await page.getByTestId("modal").waitFor({ state: "visible" });

      const emailInput: Locator = page.getByPlaceholder(EMAIL_PLACEHOLDER);
      await emailInput.waitFor({ state: "visible" });

      return emailInput;
    };

  /*
   * The reported sequence, verbatim: type a valid address, press Tab, wait long
   * enough for the account lookup to come back (it is debounced by 400ms) and
   * re-render the page. The address has to still be there.
   */
  test("keeps the email after typing it and tabbing out", async () => {
    test.setTimeout(180000);

    const emailInput: Locator = await openInviteModal();
    const email: string = Faker.generateEmail().toString();

    await emailInput.click();
    await emailInput.fill(email);
    await emailInput.press("Tab");

    // Comfortably past the 400ms debounce plus the lookup round trip.
    await ctx.page.waitForTimeout(3000);

    await expect(emailInput).toHaveValue(email);
  });

  /*
   * The second half of the report. After the address had been checked once,
   * every further keystroke made it briefly invalid again, which flipped the
   * page's state back and re-triggered the whole cascade. Typing character by
   * character is the point here - `fill` would set the value in one event and
   * never reproduce it.
   */
  test("keeps every character when the address is typed one key at a time", async () => {
    test.setTimeout(180000);

    const emailInput: Locator = await openInviteModal();
    const email: string = Faker.generateEmail().toString();

    await emailInput.click();
    await emailInput.pressSequentially(email, { delay: 60 });

    await ctx.page.waitForTimeout(3000);

    await expect(emailInput).toHaveValue(email);
  });

  /*
   * And editing an address that has already been looked up, which is what the
   * reporter did after the first wipe.
   */
  test("keeps the email while it is edited after being checked", async () => {
    test.setTimeout(180000);

    const emailInput: Locator = await openInviteModal();
    const email: string = Faker.generateEmail().toString();

    await emailInput.click();
    await emailInput.fill(email);

    // Let the lookup resolve, so the page's state is no longer "unknown".
    await ctx.page.waitForTimeout(3000);

    await emailInput.pressSequentially(".uk", { delay: 60 });
    await ctx.page.waitForTimeout(3000);

    await expect(emailInput).toHaveValue(`${email}.uk`);
  });

  /*
   * The project's Members team is picked when the dialog opens
   * (Dashboard/src/Utils/DefaultInviteTeam): this project's owner may invite
   * to it. The Team field is a multi-select dropdown that shows each picked
   * team as a removable chip alongside the Team combobox.
   */
  test("starts on the Members team", async () => {
    test.setTimeout(180000);

    await openInviteModal();

    const modal: Locator = ctx.page.getByTestId("modal");

    await expect(
      modal.getByRole("button", { name: "Remove Members", exact: true }),
    ).toBeVisible({ timeout: 30000 });
    await expect(
      modal.getByRole("combobox", { name: "Team", exact: true }),
    ).toBeVisible({ timeout: 30000 });
  });

  /*
   * The form is only fixed if it can actually be submitted, so this finishes
   * the job: pick another team in the multi-select and invite. On success the
   * Users list refreshes and displays the invited user's address.
   */
  test("invites the user once the email and team are filled in", async () => {
    test.setTimeout(180000);

    const page: Page = ctx.page;
    const emailInput: Locator = await openInviteModal();
    const email: string = Faker.generateEmail().toString();

    await emailInput.click();
    await emailInput.fill(email);
    await page.waitForTimeout(3000);

    // The address survived long enough to pick a team.
    await expect(emailInput).toHaveValue(email);

    // Members is picked to start with; open the multi-select combobox to pick Owners too.
    const modal: Locator = page.getByTestId("modal");
    await expect(
      modal.getByRole("button", { name: "Remove Members", exact: true }),
    ).toBeVisible({ timeout: 30000 });

    const teamCombobox: Locator = modal.getByRole("combobox", {
      name: "Team",
      exact: true,
    });
    await teamCombobox.click();

    const ownersOption: Locator = page
      .getByRole("option", { name: /Owners/ })
      .first();
    await ownersOption.waitFor({ state: "visible", timeout: 30000 });
    await ownersOption.click();

    await expect(
      modal.getByRole("button", { name: "Remove Owners", exact: true }),
    ).toBeVisible({ timeout: 30000 });

    // Choosing a team must not have disturbed the email either.
    await expect(emailInput).toHaveValue(email);

    await page.getByTestId("modal-footer-submit-button").click();

    await expect(page.getByText(email).first()).toBeVisible({
      timeout: 60000,
    });
  });
});
