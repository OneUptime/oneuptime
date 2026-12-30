const { test, expect } = require("@playwright/test");
const { installFixtures, projects, INBOX_TAB_NAME } = require("./fixtures");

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

// What the browser tells the app of the phone's network.
function setNetwork(page, isThere) {
  return page.evaluate((onLine) => {
    Object.defineProperty(navigator, "onLine", { configurable: true, get: () => { return onLine; } });
    navigator.connection.dispatchEvent(new Event("change"));
  }, isThere);
}

/*
 * An acknowledgement the app loses lets the escalation go on. Made without a
 * network, it waits through a restart of the server too, and needs no tap.
 */
test("an acknowledgement made offline waits until the server takes it", async ({ page }, testInfo) => {
  await installFixtures(page);
  let isRestarting = true;
  const sent = [];
  await page.route("**/api/incident-state-timeline", (route) => {
    sent.push(isRestarting ? "refused" : "taken");
    return isRestarting ? route.fulfill({ status: 503, json: {} }) : route.fallback();
  });
  await page.goto("/");
  await page.getByRole("tab", { name: INBOX_TAB_NAME }).click();
  await page.getByTestId("response-list").getByRole("button", { name: /^Incident INC-1042/ }).click();
  const acknowledge = page.getByRole("button", { name: "Acknowledge incident", exact: true });
  await expect(acknowledge).toBeVisible();

  await setNetwork(page, false);
  await acknowledge.click();
  await expect(page.getByTestId("offline-banner")).toHaveText(/No internet connection · 1 queued/);
  expect(sent).toEqual([]);

  await setNetwork(page, true);
  const waits = page.getByTestId("offline-retry-banner");
  await expect(waits).toHaveText(/1 queued change · Tap to retry/);
  await capture(page, "waits-for-the-server", testInfo);

  // Ten seconds after the server refused it, or twenty more if it was refused again.
  isRestarting = false;
  await expect.poll(() => { return sent.at(-1); }, { timeout: 40000 }).toBe("taken");
  await expect(waits).toHaveCount(0);
  await expect(page.getByTestId("offline-banner")).toHaveCount(0);
});
