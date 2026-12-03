import React from "react";
import { StyleSheet, View } from "react-native";
import { render, screen } from "@testing-library/react-native";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import Logo from "./Logo";
import { ThemeProvider } from "../theme";
import { darkColors, lightColors } from "../theme/colors";

let mockSystemScheme: "light" | "dark" = "light";

/*
 * react-native exposes useColorScheme through a getter, which cannot be spied
 * on, so the module behind it is replaced instead.
 */
jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" => {
      return mockSystemScheme;
    },
  };
});

beforeEach(() => {
  mockSystemScheme = "light";
});

/*
 * The mark on the sign-in, server-URL, two-factor and biometric-lock screens -
 * every screen shown to someone who is not yet logged in, and the lock screen
 * shown to someone being woken up.
 *
 * It is drawn from an SVG string held in the component rather than fetched or
 * loaded from an asset, and that is the property worth guarding: those screens
 * are the ones most likely to be reached on a bad network, on a handset that
 * has just come back from being offline. A logo that needed the network would
 * be missing at exactly the wrong moment.
 */

type RenderedElement = ReturnType<typeof screen.getByText>;

function svg(): RenderedElement {
  return screen.root as RenderedElement;
}

describe("How large the logo is drawn", () => {
  test("a size given by the caller is used for both dimensions", async () => {
    /*
     * Square by construction: the mark is drawn on a square viewBox, so a
     * width applied without the matching height would letterbox it.
     */
    await render(<Logo size={90} />);

    expect(svg().props.width).toBe(90);
    expect(svg().props.height).toBe(90);
  });

  test("a caller that does not care gets the default size", async () => {
    await render(<Logo />);

    expect(svg().props.width).toBe(32);
    expect(svg().props.height).toBe(32);
  });

  test("different callers get different sizes from the same component", async () => {
    const small: { unmount: () => Promise<void> } = await render(
      <Logo size={40} />,
    );
    expect(svg().props.width).toBe(40);
    await small.unmount();

    await render(<Logo size={76} />);
    expect(svg().props.width).toBe(76);
  });
});

describe("What the logo is made of", () => {
  test("renders a readable dark wordmark on the new light sign-in canvas", async () => {
    await render(<Logo variant="wordmark" size={25} color="#17212F" />);
    expect(svg().props.width).toBeCloseTo(130.36, 2);
    expect(svg().props.height).toBe(25);
    const xml: string = svg().props.xml as string;
    expect(xml).toContain('fill="#17212F"');
    expect(xml).toContain('viewBox="0 -62 438 84"');
    expect(Array.from(xml.matchAll(/<use /g))).toHaveLength(9);
    expect(xml).not.toContain("rgb(100%, 100%, 100%)");
  });

  test("allows an inverse square mark without changing the supplied artwork", async () => {
    await render(<Logo color="#FFFFFF" />);
    const xml: string = svg().props.xml as string;
    expect(xml).toContain('fill="#FFFFFF"');
    expect(xml).toContain("49.409485%");
  });

  test("applies an explicit accentColor to the square mark too", async () => {
    await render(<Logo color="#FFFFFF" accentColor="#4F46E5" />);
    const xml: string = svg().props.xml as string;
    expect(xml).toContain('fill="#4F46E5"');
    expect(xml).not.toContain("49.409485%");
  });

  test("co-mounted navigation screens have independent SVG glyph IDs and references", async () => {
    await render(
      <View>
        <View testID="first-logo">
          <Logo />
        </View>
        <View testID="second-logo">
          <Logo />
        </View>
      </View>,
    );
    const first: RenderedElement = screen.getByTestId("first-logo")
      .children[0] as RenderedElement;
    const second: RenderedElement = screen.getByTestId("second-logo")
      .children[0] as RenderedElement;
    const firstXml: string = first.props.xml as string;
    const secondXml: string = second.props.xml as string;
    const firstIds: string[] = Array.from(
      firstXml.matchAll(/id="([^"]+)"/g),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );
    const secondIds: string[] = Array.from(
      secondXml.matchAll(/id="([^"]+)"/g),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );
    expect(firstIds.length).toBeGreaterThan(0);
    expect(secondIds.length).toBe(firstIds.length);
    expect(
      firstIds.some((id: string): boolean => {
        return secondIds.includes(id);
      }),
    ).toBe(false);
    for (const xml of [firstXml, secondXml]) {
      const ids: Set<string> = new Set(
        Array.from(
          xml.matchAll(/id="([^"]+)"/g),
          (match: RegExpMatchArray): string => {
            return match[1]!;
          },
        ),
      );
      const references: string[] = Array.from(
        xml.matchAll(/xlink:href="#([^"]+)"/g),
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      );
      expect(references.length).toBeGreaterThan(0);
      expect(
        references.every((id: string): boolean => {
          return ids.has(id);
        }),
      ).toBe(true);
    }
  });

  test("resizing a mounted logo keeps its glyph references stable", async () => {
    const view: Awaited<ReturnType<typeof render>> = await render(
      <Logo size={32} />,
    );
    const initial: string = svg().props.xml as string;
    await view.rerender(<Logo size={64} />);
    expect(svg().props.xml).toBe(initial);
  });

  test("the artwork travels with the app rather than being fetched", async () => {
    /*
     * The assertion is on the markup being present and complete, because that
     * is what makes the mark render on a handset with no connection. If this
     * ever became a URL or an asset require, this is the test that should have
     * to be rewritten deliberately.
     */
    await render(<Logo />);

    const xml: string = svg().props.xml as string;

    expect(typeof xml).toBe("string");
    expect(xml).toContain("<svg");
    expect(xml.trimEnd().endsWith("</svg>")).toBe(true);
  });

  test("a style from the caller reaches the rendered mark", async () => {
    /*
     * The auth screens position the logo themselves - centred, with a margin
     * under it - so a style that stopped being forwarded would pile the logo
     * on top of the title.
     *
     * Flattened first because react-native-svg layers three styles onto the
     * view it renders: its own defaults, the caller's, and the width and
     * height it derives from `size`. Reading the array's second entry would be
     * asserting the order that library happens to compose them in.
     */
    await render(<Logo size={72} style={{ marginBottom: 24 }} />);

    const style: Record<string, unknown> = StyleSheet.flatten(
      svg().props.style,
    ) as Record<string, unknown>;

    expect(style.marginBottom).toBe(24);
  });

  test("the caller's style does not cost the logo its size", async () => {
    await render(<Logo size={72} style={{ marginBottom: 24 }} />);

    const style: Record<string, unknown> = StyleSheet.flatten(
      svg().props.style,
    ) as Record<string, unknown>;

    expect(style.width).toBe(72);
    expect(style.height).toBe(72);
  });
});

describe("The logo follows the theme", () => {
  /*
   * The letters used to default to a fixed near-black. The moment the app
   * followed the system into dark mode, every caller that did not pass a
   * colour drew an invisible wordmark on the dark canvas.
   */
  function logoXml(): string {
    return (screen.getByTestId("logo").children[0] as RenderedElement).props
      .xml as string;
  }

  async function renderThemed(ui: React.ReactElement): Promise<void> {
    await render(
      <ThemeProvider>
        <View testID="logo">{ui}</View>
      </ThemeProvider>,
    );
  }

  test("outside a provider the letters use the light theme's primary text", async () => {
    await render(<Logo variant="wordmark" />);

    const xml: string = svg().props.xml as string;
    expect(xml).toContain(`fill="${lightColors.textPrimary}"`);
    expect(xml).toContain(`fill="${lightColors.actionPrimary}"`);
    expect(xml).not.toContain("#17212F");
    expect(xml).not.toContain("#3155D9");
  });

  test("in dark mode the wordmark letters and square switch to the dark tokens", async () => {
    mockSystemScheme = "dark";
    await renderThemed(<Logo variant="wordmark" size={26} />);

    const xml: string = logoXml();
    expect(xml).toContain(`fill="${darkColors.textPrimary}"`);
    expect(xml).toContain(`fill="${darkColors.actionPrimary}"`);
    expect(xml).not.toContain(`fill="${lightColors.textPrimary}"`);
  });

  test("in dark mode the square mark's letters are light too", async () => {
    mockSystemScheme = "dark";
    await renderThemed(<Logo />);

    const xml: string = logoXml();
    expect(xml).toContain(`fill="${darkColors.textPrimary}"`);
    expect(xml).not.toContain("rgb(100%, 100%, 100%)");
  });

  test("in light mode the themed wordmark is the dark primary text", async () => {
    mockSystemScheme = "light";
    await renderThemed(<Logo variant="wordmark" />);

    expect(logoXml()).toContain(`fill="${lightColors.textPrimary}"`);
  });

  test("an explicit colour and accent still win over the theme", async () => {
    mockSystemScheme = "dark";
    await renderThemed(
      <Logo variant="wordmark" color="#FFFFFF" accentColor="#7ED957" />,
    );

    const xml: string = logoXml();
    expect(xml).toContain('fill="#FFFFFF"');
    expect(xml).toContain('fill="#7ED957"');
    expect(xml).not.toContain(`fill="${darkColors.textPrimary}"`);
  });
});
