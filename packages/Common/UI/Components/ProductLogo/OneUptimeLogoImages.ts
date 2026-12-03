import OneUptimeLogo from "../../Images/logos/OneUptimeSVG/3-transparent.svg";
import OneUptimeLogoForDarkTheme from "../../Images/logos/OneUptimeSVG/3-transparent-dark.svg";
import OneUptimeMark from "../../Images/logos/OneUptimeSVG/mark-transparent.svg";
import OneUptimeMarkForDarkTheme from "../../Images/logos/OneUptimeSVG/mark-transparent-dark.svg";

/*
 * OneUptime's wordmark and its mark (its "Up" and green square), each with
 * a file for a dark background: the same SVG with its dark letters
 * (#121212) made light (#f8fafc), as Common/Server/Static/Brand's
 * oneuptime-logo-dark.svg is. Common/Tests/UI/Components/
 * OneUptimeLogoImages.test.ts holds each dark file to exactly that.
 *
 * Two files, not one recoloured in the browser: a production build sends
 * a file this large as a file of its own, at its own address (Common/UI/
 * esbuild-config.js, createFileLoaderPlugin, #12421). There is no data:
 * URL to decode and recolour, and a page downloads only the one it draws.
 *
 * Kept apart from ProductLogo so a test can tell the light from the dark:
 * jest gives every .svg the same stand-in.
 */
export interface ThemedImage {
  light: string;
  dark: string;
}

export const ONEUPTIME_LOGO: ThemedImage = {
  light: OneUptimeLogo,
  dark: OneUptimeLogoForDarkTheme,
};

/*
 * Only the Dashboard's header draws it, on a small screen
 * (getProductMarkSource). A bundle that never asks for it, such as the
 * sign-in pages', is built without it.
 */
export const ONEUPTIME_MARK: ThemedImage = {
  light: OneUptimeMark,
  dark: OneUptimeMarkForDarkTheme,
};
