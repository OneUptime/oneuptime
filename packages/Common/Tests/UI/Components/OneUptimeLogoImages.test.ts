import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * OneUptime's wordmark and mark, each with a file for a dark background
 * (Common/UI/Components/ProductLogo/OneUptimeLogoImages.ts, #12421).
 *
 * The dark files used to be made in the browser, on every page start: the
 * bundle carried the SVG as a base64 data: URL, and ProductLogo decoded it,
 * recoloured its dark letters and encoded it again. A production build now
 * writes each SVG as a file of its own, so there is no data: URL to
 * recolour. The dark files are made once, here in the repository, and these
 * tests hold each one to exactly what the browser made: its light file with
 * every #121212 made #f8fafc. A rebrand that changes a light file fails
 * here until its dark file is made again.
 */

const COMMON: string = path.resolve(__dirname, "..", "..", "..");
const LOGOS: string = path.join(
  COMMON,
  "UI",
  "Images",
  "logos",
  "OneUptimeSVG",
);
const BRAND: string = path.join(COMMON, "Server", "Static", "Brand");
const COMPONENTS: string = path.join(COMMON, "UI", "Components", "ProductLogo");

// The dark letters, and what a dark background draws them in.
const DARK_LETTERS: string = "#121212";
const LIGHT_LETTERS: string = "#f8fafc";

interface ThemedFiles {
  name: string;
  light: string;
  dark: string;
}

const IMAGES: ReadonlyArray<ThemedFiles> = [
  {
    name: "the wordmark",
    light: "3-transparent.svg",
    dark: "3-transparent-dark.svg",
  },
  {
    name: "the mark",
    light: "mark-transparent.svg",
    dark: "mark-transparent-dark.svg",
  },
];

const read: (file: string) => string = (file: string): string => {
  return fs.readFileSync(path.join(LOGOS, file), "utf8");
};

describe("OneUptime's images for a dark background", () => {
  test.each(IMAGES)(
    "$name's dark file is its light file with its dark letters light",
    (image: ThemedFiles) => {
      const light: string = read(image.light);
      const dark: string = read(image.dark);

      expect(light).toContain(DARK_LETTERS);
      expect(dark).toBe(light.split(DARK_LETTERS).join(LIGHT_LETTERS));
      expect(dark).not.toContain(DARK_LETTERS);
    },
  );

  test("the mark's green square is kept in both", () => {
    expect(read("mark-transparent.svg")).toContain('fill="#7ed957"');
    expect(read("mark-transparent-dark.svg")).toContain('fill="#7ed957"');
  });

  test("the wordmark's files are the bytes the server-rendered pages draw", () => {
    expect(
      fs
        .readFileSync(path.join(LOGOS, "3-transparent.svg"))
        .equals(fs.readFileSync(path.join(BRAND, "oneuptime-logo.svg"))),
    ).toBe(true);
    expect(
      fs
        .readFileSync(path.join(LOGOS, "3-transparent-dark.svg"))
        .equals(fs.readFileSync(path.join(BRAND, "oneuptime-logo-dark.svg"))),
    ).toBe(true);
  });

  test("each is large enough that a production build sends it as a file of its own", () => {
    /*
     * Common/UI/esbuild-config.js inlines a file under INLINE_ASSET_LIMIT
     * bytes. These four are well over it, so a page downloads only the one
     * it draws, from the browser's cache after the first visit.
     */
    const config: string = fs.readFileSync(
      path.join(COMMON, "UI", "esbuild-config.js"),
      "utf8",
    );
    const limit: RegExpMatchArray | null = config.match(
      /const INLINE_ASSET_LIMIT = (\d+);/,
    );

    expect(limit).not.toBeNull();

    for (const image of IMAGES) {
      for (const file of [image.light, image.dark]) {
        const bytes: number = fs.statSync(path.join(LOGOS, file)).size;

        expect([file, bytes > Number(limit![1])]).toEqual([file, true]);
      }
    }
  });
});

describe("the components that draw them", () => {
  const images: string = fs.readFileSync(
    path.join(COMPONENTS, "OneUptimeLogoImages.ts"),
    "utf8",
  );
  const productLogo: string = fs.readFileSync(
    path.join(COMPONENTS, "ProductLogo.tsx"),
    "utf8",
  );

  test("OneUptimeLogoImages imports all four files", () => {
    for (const image of IMAGES) {
      for (const file of [image.light, image.dark]) {
        expect(images).toContain(
          `from "../../Images/logos/OneUptimeSVG/${file}";`,
        );
      }
    }
  });

  test("ProductLogo takes them from there, and recolours nothing as a page starts", () => {
    expect(productLogo).toContain(
      'import { ONEUPTIME_LOGO, ONEUPTIME_MARK } from "./OneUptimeLogoImages";',
    );
    expect(productLogo).not.toMatch(/\.svg"/);
    expect(productLogo).not.toMatch(/\batob\b|\bbtoa\b/);
    expect(productLogo).not.toContain(DARK_LETTERS);
  });
});
