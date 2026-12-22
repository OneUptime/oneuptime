/*
 * Tailwind's runtime, for markup no build can know (#12407).
 *
 * A frontend's pages link the stylesheet its build compiled for every class
 * its code writes (Common/UI/esbuild-tailwind.js). Markup a customer wrote
 * is not code: a status page's own header and footer HTML may carry any
 * Tailwind class, and on the page itself - on its own domain, where that
 * HTML is drawn - the page loads Tailwind's runtime, as every page once did
 * (App/FeatureSet/Frontend/Index.ts). The Dashboard draws the same HTML in
 * its live preview of the page: there it asks for the runtime, which styles
 * those classes as it did when the Dashboard loaded it from the start.
 *
 * The page's stylesheet partial loads it (Common/Server/Views/Partials/
 * TailwindStylesheet.ejs: window.oneUptimeLoadTailwindRuntime), once,
 * configured as the page is. A page without it loads the runtime from the
 * start (npm run dev before the first build) and has none to ask for.
 */

interface TailwindRuntimeWindow {
  oneUptimeLoadTailwindRuntime?: (() => void) | undefined;
}

// A tag with a class attribute: what the runtime would style.
const CLASS_ATTRIBUTE: RegExp = /<[^>]*\sclass\s*=/i;

// Whether markup carries a class attribute.
export const hasClassAttribute: (html: string | null | undefined) => boolean = (
  html: string | null | undefined,
): boolean => {
  return CLASS_ATTRIBUTE.test(html || "");
};

// Loads the runtime, if the page has it to load and has not yet.
export const loadTailwindRuntime: () => void = (): void => {
  if (typeof window === "undefined") {
    return;
  }

  const load: unknown = (window as TailwindRuntimeWindow)
    .oneUptimeLoadTailwindRuntime;

  if (typeof load === "function") {
    load();
  }
};

// Loads the runtime where the markup carries a class it may not have.
export const loadTailwindRuntimeFor: (
  markup: ReadonlyArray<string | null | undefined>,
) => void = (markup: ReadonlyArray<string | null | undefined>): void => {
  if (markup.some(hasClassAttribute)) {
    loadTailwindRuntime();
  }
};
