import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { DOMWindow, JSDOM } from "jsdom";
import path from "path";

const VIEWS_ROOT: string = path.join(__dirname, "..", "Views");
const NAV_TEMPLATE: string = path.join(VIEWS_ROOT, "nav.ejs");

let navHtml: string = "";
let openedWindow: DOMWindow | null = null;

/*
 * The header's menus are a file the nav loads at the end of the header
 * (Static/js/site-nav.js, #12711). jsdom fetches nothing, so the script
 * goes in where the nav loads it, to run where the page runs it.
 */
const NAV_SCRIPT: string = fs.readFileSync(
  path.join(__dirname, "..", "Static", "js", "site-nav.js"),
  "utf-8",
);

beforeAll(async () => {
  const rendered: string = (await ejs.renderFile(
    NAV_TEMPLATE,
    {},
    { views: [VIEWS_ROOT] },
  )) as string;
  const tag: string = '<script src="/js/site-nav.js"></script>';

  expect(rendered.split(tag)).toHaveLength(2);
  navHtml = rendered.replace(tag, () => {
    return `<script>${NAV_SCRIPT}</script>`;
  });
});

afterEach(() => {
  openedWindow?.close();
  openedWindow = null;
});

function openNav(): DOMWindow {
  const dom: JSDOM = new JSDOM(
    `<!DOCTYPE html><html><body>${navHtml}<main id="outside">Outside</main></body></html>`,
    {
      url: "https://oneuptime.com/",
      runScripts: "dangerously",
    },
  );
  openedWindow = dom.window;
  return dom.window;
}

describe("Home navigation dropdown accessibility and Sign up hover", () => {
  test("desktop and mobile Sign up links darken on hover with hover:bg-gray-800", () => {
    const win: DOMWindow = openNav();
    const desktopSignUp: HTMLElement | null = win.document.querySelector(
      '[data-testid="Sign-up"]',
    );
    expect(desktopSignUp).not.toBeNull();
    expect(desktopSignUp!.className).toContain("bg-gray-900");
    expect(desktopSignUp!.className).toContain("hover:bg-gray-800");
    expect(desktopSignUp!.className).not.toContain("hover:bg-gray-900");

    const mobileSignUp: HTMLAnchorElement | null = win.document.querySelector(
      '#mobile-menu a[href="/accounts/register"]',
    );
    expect(mobileSignUp).not.toBeNull();
    expect(mobileSignUp!.className).toContain("hover:bg-gray-800");
    expect(mobileSignUp!.className).not.toContain("hover:bg-gray-900");
  });

  test("Enterprise and Resources triggers toggle on click, update aria-expanded, and close siblings", () => {
    const win: DOMWindow = openNav();
    const doc: Document = win.document;

    const enterpriseBtn: HTMLButtonElement = doc.getElementById(
      "solutions-menu-button",
    ) as HTMLButtonElement;
    const enterpriseMenu: HTMLElement = doc.getElementById(
      "solutions-menu",
    ) as HTMLElement;
    const resourcesBtn: HTMLButtonElement = doc.getElementById(
      "resources-menu-button",
    ) as HTMLButtonElement;
    const resourcesMenu: HTMLElement = doc.getElementById(
      "resources-menu",
    ) as HTMLElement;

    expect(enterpriseBtn.getAttribute("aria-controls")).toBe("solutions-menu");
    expect(enterpriseBtn.getAttribute("aria-expanded")).toBe("false");
    expect(enterpriseMenu.hidden).toBe(true);

    // Click to open Enterprise.
    enterpriseBtn.click();
    expect(enterpriseMenu.hidden).toBe(false);
    expect(enterpriseBtn.getAttribute("aria-expanded")).toBe("true");

    // Clicking Resources opens Resources and closes Enterprise.
    resourcesBtn.click();
    expect(resourcesMenu.hidden).toBe(false);
    expect(resourcesBtn.getAttribute("aria-expanded")).toBe("true");
    expect(enterpriseMenu.hidden).toBe(true);
    expect(enterpriseBtn.getAttribute("aria-expanded")).toBe("false");

    // Clicking Resources again toggles it closed.
    resourcesBtn.click();
    expect(resourcesMenu.hidden).toBe(true);
    expect(resourcesBtn.getAttribute("aria-expanded")).toBe("false");
  });

  test("Escape closes an open dropdown and returns focus to its trigger; outside click also closes", () => {
    const win: DOMWindow = openNav();
    const doc: Document = win.document;

    const enterpriseBtn: HTMLButtonElement = doc.getElementById(
      "solutions-menu-button",
    ) as HTMLButtonElement;
    const enterpriseMenu: HTMLElement = doc.getElementById(
      "solutions-menu",
    ) as HTMLElement;

    // ArrowDown opens and moves focus into the menu.
    enterpriseBtn.focus();
    enterpriseBtn.dispatchEvent(
      new win.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }),
    );
    expect(enterpriseMenu.hidden).toBe(false);
    expect(enterpriseBtn.getAttribute("aria-expanded")).toBe("true");
    expect(enterpriseMenu.contains(doc.activeElement)).toBe(true);

    // Escape closes and returns focus to trigger.
    doc.dispatchEvent(
      new win.KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
    expect(enterpriseMenu.hidden).toBe(true);
    expect(enterpriseBtn.getAttribute("aria-expanded")).toBe("false");
    expect(doc.activeElement).toBe(enterpriseBtn);

    // Open again and click outside to close.
    enterpriseBtn.click();
    expect(enterpriseMenu.hidden).toBe(false);
    (doc.getElementById("outside") as HTMLElement).click();
    expect(enterpriseMenu.hidden).toBe(true);
    expect(enterpriseBtn.getAttribute("aria-expanded")).toBe("false");
  });

  test("hovering onto Enterprise or Resources before clicking keeps the menu open on the first click and closes on the second", () => {
    const win: DOMWindow = openNav();
    const doc: Document = win.document;

    for (const pair of [
      {
        dropdownId: "solutions-dropdown",
        buttonId: "solutions-menu-button",
        menuId: "solutions-menu",
      },
      {
        dropdownId: "resources-dropdown",
        buttonId: "resources-menu-button",
        menuId: "resources-menu",
      },
    ]) {
      const dropdown: HTMLElement = doc.getElementById(
        pair.dropdownId,
      ) as HTMLElement;
      const button: HTMLButtonElement = doc.getElementById(
        pair.buttonId,
      ) as HTMLButtonElement;
      const menu: HTMLElement = doc.getElementById(pair.menuId) as HTMLElement;

      // Real browsers and Playwright fire mouseenter/mouseover before click.
      dropdown.dispatchEvent(new win.MouseEvent("mouseenter"));
      button.dispatchEvent(new win.MouseEvent("mouseover", { bubbles: true }));
      expect(menu.hidden).toBe(false);
      expect(button.getAttribute("aria-expanded")).toBe("true");

      // First click after hover must keep the menu open rather than slamming it shut.
      button.click();
      expect(menu.hidden).toBe(false);
      expect(button.getAttribute("aria-expanded")).toBe("true");

      // Moving inside the menu must not re-arm the hover guard.
      menu.dispatchEvent(new win.MouseEvent("mouseover", { bubbles: true }));

      // A deliberate second click closes the menu.
      button.click();
      expect(menu.hidden).toBe(true);
      expect(button.getAttribute("aria-expanded")).toBe("false");
    }
  });
});
