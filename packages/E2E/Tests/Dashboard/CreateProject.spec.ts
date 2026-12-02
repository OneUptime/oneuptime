import {
  BASE_URL,
  E2E_SIGNUP_PASSWORD,
  IS_BILLING_ENABLED,
} from "../../Config";
import { Page, expect, test, Response, Locator } from "@playwright/test";
import URL from "Common/Types/API/URL";
import Faker from "Common/Utils/Faker";
import selectProjectPlan from "../Helpers/selectProjectPlan";
import submitSignup from "../Helpers/submitSignup";

const projectDashboardUrlRegex: RegExp =
  /\/dashboard\/([a-f0-9-]+)(?:\/home\/?)?$/;

test.describe.skip("Project Creation", () => {
  test("should be able to create a new project", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Register a new user first
    let pageResult: Response | null = await page.goto(
      URL.fromString(BASE_URL.toString())
        .addRoute("/accounts/register")
        .toString(),
    );

    while (pageResult?.status() === 504 || pageResult?.status() === 502) {
      try {
        pageResult = await page.reload();
      } catch {
        pageResult = await page.goto(
          URL.fromString(BASE_URL.toString())
            .addRoute("/accounts/register")
            .toString(),
        );
      }
    }

    const email: string = Faker.generateEmail().toString();

    await page.getByTestId("email").click();
    await page.getByTestId("email").fill(email);
    await page.getByTestId("email").press("Tab");
    await page.getByTestId("name").fill("E2E Test User");
    await page.getByTestId("name").press("Tab");

    await page.getByTestId("password").fill(E2E_SIGNUP_PASSWORD);
    await submitSignup({ page, email, password: E2E_SIGNUP_PASSWORD });

    await page.waitForURL(
      URL.fromString(BASE_URL.toString())
        .addRoute("/dashboard/welcome")
        .toString(),
    );

    const welcomeForm: Locator = page.getByTestId(
      "welcome-create-project-form",
    );
    await welcomeForm.waitFor({ state: "visible" });
    const formSubmitButton: Locator = page.locator(
      "#create-project-from-submit-button",
    );

    // Fill in the project name directly in the inline Welcome form
    const projectName: string =
      "E2E Test Project " + Faker.generateName().toString();
    await page
      .locator("#create-project-from input[type='text']")
      .first()
      .fill(projectName);

    if (IS_BILLING_ENABLED) {
      /*
       * One page, with no Next: the plan picker is under the name, with Free
       * picked, and the promo code folded under More fields.
       */
      await expect(formSubmitButton).toBeVisible();
      await expect(
        welcomeForm.getByRole("radio", { name: "Free" }),
      ).toBeChecked();

      await selectProjectPlan({ page, submitButton: formSubmitButton });

      // Submit the form to create the project
      await formSubmitButton.click();
    } else {
      // Submit the form to create the project
      await formSubmitButton.click();
    }

    /*
     * Wait for navigation to the project dashboard.
     * The app does a hard reload (window.location.href) after project creation.
     * Use toHaveURL assertion which polls the URL, avoiding issues with
     * navigation event detection during hard reloads.
     */
    await expect(page).toHaveURL(projectDashboardUrlRegex, { timeout: 120000 });

    // Give any final redirect triggered by project selection time to settle.
    await page.waitForTimeout(2000);
  });
});
