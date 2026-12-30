import {
  BASE_URL,
  E2E_SIGNUP_PASSWORD,
  IS_USER_REGISTERED,
  registerUrl,
} from "../../Config";
import { Page, expect, test, Response } from "@playwright/test";
import URL from "Common/Types/API/URL";
import Faker from "Common/Utils/Faker";
import submitSignup from "../Helpers/submitSignup";

test.describe("Account Registration", () => {
  test("should register a new account", async ({ page }: { page: Page }) => {
    if (IS_USER_REGISTERED) {
      // pass this test if user is already registered
      return;
    }

    // please make sure the dashboard is up before signing up the user.
    let dashboardPageResult: Response | null = await page.goto(
      URL.fromString(BASE_URL.toString()).addRoute("/dashboard").toString(),
    );

    while (
      dashboardPageResult?.status() === 504 ||
      dashboardPageResult?.status() === 502
    ) {
      try {
        // reload page if it fails to load
        dashboardPageResult = await page.reload();
      } catch {
        // reload page if it fails to load
        dashboardPageResult = await page.goto(
          URL.fromString(BASE_URL.toString()).addRoute("/dashboard").toString(),
        );
      }
    }

    /*
     * Nobody is signed in, so the Dashboard moves on to the sign-in page by
     * itself. It arrives there first: Firefox drops a goto that the page's own
     * navigation meets halfway (NS_BINDING_ABORTED).
     */
    await page.waitForURL(/\/accounts\/login/);

    let pageResult: Response | null = await page.goto(registerUrl().toString());

    while (pageResult?.status() === 504 || pageResult?.status() === 502) {
      try {
        // reload page if it fails to load
        pageResult = await page.reload();
      } catch {
        // reload page if it fails to load
        pageResult = await page.goto(registerUrl().toString());
      }
    }

    const email: string = Faker.generateEmail().toString();

    await page.getByTestId("email").click();
    await page.getByTestId("email").fill(email);
    await page.getByTestId("email").press("Tab");
    await page.getByTestId("name").fill("sample");
    await page.getByTestId("name").press("Tab");

    await page.getByTestId("password").fill(E2E_SIGNUP_PASSWORD);

    /*
     * On the hosted stack this also proves the gate: the new account is held
     * at "check your email" until the welcome link is followed.
     */
    await submitSignup({ page, email, password: E2E_SIGNUP_PASSWORD });

    // wait for navigation with base url
    await page.waitForURL(
      URL.fromString(BASE_URL.toString())
        .addRoute("/dashboard/welcome")
        .toString(),
    );
    expect(page.url()).toBe(
      URL.fromString(BASE_URL.toString())
        .addRoute("/dashboard/welcome")
        .toString(),
    );

    await expect(page.getByTestId("welcome-create-project-form")).toBeVisible();
  });
});
