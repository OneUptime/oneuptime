const { test, expect } = require("@playwright/test");
const { installFixtures, projects } = require("./fixtures");

/*
 * A network without the internet (#22236): an air-gapped site, whose OneUptime
 * server answers there, or a Wi-Fi nobody has signed in to, where it does not.
 * In a browser NetInfo asks `HEAD /` whether there is internet, and the app
 * asks the server itself.
 */
const LONG_NAME = "Aurora Production Europe, Payments and Checkout";

async function openWithoutInternet(page, { serverAnswers }) {
  await installFixtures(page);
  await page.route("**/api/project/get-list*", (route) => {
    const data = [{ ...projects[0], name: LONG_NAME }, projects[1]];
    return route.fulfill({ json: { data, count: data.length } });
  });
  let timesAsked = 0;
  await page.route("**/api/status", (route) => {
    timesAsked += 1;
    return serverAnswers ? route.fulfill({ json: { status: "ok" } }) : route.abort();
  });
  await page.route((url) => { return url.pathname === "/"; }, (route) => {
    return route.request().method() === "HEAD" ? route.fulfill({ status: 503 }) : route.fallback();
  });
  await page.goto("/");
  await expect(page.getByTestId("project-switcher")).toContainText(LONG_NAME);
  await expect.poll(() => { return timesAsked; }).toBeGreaterThan(0);
}

async function capture(page, name, testInfo) {
  await page.evaluate(() => { return document.fonts.ready; });
  await page.waitForTimeout(350);
  const destination = testInfo.outputPath(`${name}.png`);
  await page.screenshot({ path: destination, animations: "disabled" });
  await testInfo.attach(name, { path: destination, contentType: "image/png" });
}

test("nothing is said where the OneUptime server answers", async ({ page }, testInfo) => {
  await openWithoutInternet(page, { serverAnswers: true });
  await capture(page, "server-answers", testInfo);
  await expect(page.getByTestId("offline-banner")).toHaveCount(0);
});

test("the line that the app is offline leaves the project switcher free", async ({ page }, testInfo) => {
  await openWithoutInternet(page, { serverAnswers: false });
  const line = page.getByTestId("offline-banner");
  const switcher = page.getByTestId("project-switcher");
  await expect(line).toHaveText(/No internet connection/);
  await capture(page, "server-does-not-answer", testInfo);

  const top = await line.boundingBox();
  const below = await switcher.boundingBox();
  const { width, height } = page.viewportSize();
  expect(top).toMatchObject({ x: 0, y: 0, width });
  expect(top.y + top.height).toBeLessThanOrEqual(below.y);

  // The app gives up the room at its top, not at its bottom.
  const tab = await page.getByRole("tab", { name: "Settings", exact: true }).boundingBox();
  expect(tab.y + tab.height).toBeLessThanOrEqual(height);

  await switcher.click();
  await page.getByTestId(`project-switcher-option-${projects[1]._id}`).click();
  await expect(switcher).toContainText(projects[1].name);
});
