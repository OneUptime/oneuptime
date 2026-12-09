import SupportBundle from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SupportBundle";
import { SUPPORT_BUNDLE_CONTENTS } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SupportBundleContents";
import "@testing-library/jest-dom";
import { afterEach, describe, expect, it } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";

/*
 * Regression tests for Admin Dashboard > Health > Support Bundle (issue #13013).
 *
 * The "What's included" box rendered a blank pale-indigo square because
 * <Icon icon={IconProp.Archive} size={SizeProp.Regular} /> passed no className
 * and Icon.tsx skipped SizeProp sizing whenever className was absent, causing
 * the SVG inside the flex container to collapse to 0x0.
 */

const createEnglishI18n: () => i18n = (): i18n => {
  const instance: i18n = createInstance();

  void instance.init({
    lng: "en",
    resources: { en: { translation: {} } },
    interpolation: { escapeValue: false },
  });

  return instance;
};

describe("Admin Dashboard SupportBundle icons", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders a visible, explicitly sized Archive icon inside the What's included badge", () => {
    const { container } = render(
      <I18nextProvider i18n={createEnglishI18n()}>
        <SupportBundle />
      </I18nextProvider>,
    );

    const badge: HTMLElement | null = container.querySelector(".bg-indigo-50");

    expect(badge).not.toBeNull();
    expect(badge).toHaveAttribute("aria-hidden", "true");

    const svg: SVGElement | null = badge!.querySelector("svg");

    expect(svg).not.toBeNull();
    expect(svg!.querySelectorAll("path").length).toBeGreaterThan(0);

    const classes: Array<string> = (svg!.getAttribute("class") || "")
      .split(/\s+/)
      .filter(Boolean);

    expect(classes).toContain("h-5");
    expect(classes).toContain("w-5");
    expect(classes).not.toContain("undefined");
  });

  it("renders every icon in the SupportBundle card with explicit dimensions and no 'undefined' class", () => {
    const { container } = render(
      <I18nextProvider i18n={createEnglishI18n()}>
        <SupportBundle />
      </I18nextProvider>,
    );

    const svgs: Array<SVGElement> = Array.from(
      container.querySelectorAll("svg"),
    );

    /*
     * 1 Archive badge + a checkmark for each section of the bundle
     * (SUPPORT_BUNDLE_CONTENTS, #12796) + 1 footer shield + 1 Download
     * button icon.
     */
    expect(svgs).toHaveLength(SUPPORT_BUNDLE_CONTENTS.length + 3);

    for (const svg of svgs) {
      const classes: Array<string> = (svg.getAttribute("class") || "")
        .split(/\s+/)
        .filter(Boolean);

      expect(classes).not.toContain("undefined");
      expect(
        classes.some((c: string): boolean => {
          return c.startsWith("h-");
        }),
      ).toBe(true);
      expect(
        classes.some((c: string): boolean => {
          return c.startsWith("w-");
        }),
      ).toBe(true);
      expect(svg.querySelectorAll("*").length).toBeGreaterThan(0);
    }
  });

  it("keeps the Download support bundle button in a non-shrinking wrapper", () => {
    render(
      <I18nextProvider i18n={createEnglishI18n()}>
        <SupportBundle />
      </I18nextProvider>,
    );

    const button: HTMLElement = screen.getByRole("button", {
      name: "Download support bundle",
    });

    expect(button.parentElement).toHaveClass("flex-shrink-0");
  });
});
