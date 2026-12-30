import { Browser, BrowserType } from "playwright";

/*
 * A browser, started as the runner starts it (SyntheticBrowser): by the path
 * of its program. Without the path, Playwright starts Chromium's headless
 * shell, a smaller build that no check runs in, and that the runner's image
 * does not have (#22178).
 */
export default async function launchRunnerBrowser(
  browserType: BrowserType,
): Promise<Browser> {
  return await browserType.launch({
    executablePath: browserType.executablePath(),
  });
}
