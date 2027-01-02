import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { SESSION_REPLAY_NO_PAGE_RECORDED } from "Common/Types/Rum/SessionReplayPageRules";
import { SessionReplayConfigResponse } from "Common/Types/Rum/SessionReplay";
import { LoaderConfig } from "./Config";
import { debugWarn } from "./Debug";

/*
 * What the PAGE asks of masking, on top of the application's policy, and
 * what this browser can do with the selectors of both.
 *
 * The policy (the RUM application's settings, served as the replay config)
 * decides how much is masked. A page can ask for more, never for less:
 *
 *   window.__ONEUPTIME_SESSION_REPLAY__ = {
 *     host, token, appIdentifier,
 *     maskAllText: true,                       // MaskAllText, whatever the policy says
 *     blockSelectors: ["img", "pre", "code"],  // added to the policy's
 *   };
 *
 * It exists for a page that knows it shows other people's data and must not
 * depend on somebody keeping a setting right elsewhere: OneUptime's own
 * Dashboard (issue #6834) forces MaskAllText and blocks images, canvases,
 * code and log lines this way, so a policy changed by mistake cannot record
 * a customer's logs in plain text.
 *
 * Read from the init global only, and here rather than in Config: the loader
 * stub reads the init options under a byte budget, and nothing it decides
 * depends on these two. Bundled into the recorder artifact only - the loader
 * must never import this file (SourceHygiene.test.ts).
 */

const INIT_GLOBAL: string = "__ONEUPTIME_SESSION_REPLAY__";

// As many as a page sensibly lists, each as long as a selector sensibly is.
export const MAX_PAGE_BLOCK_SELECTORS: number = 50;
export const MAX_PAGE_BLOCK_SELECTOR_LENGTH: number = 200;

export interface PageMaskingOptions {
  maskAllText: boolean;
  blockSelectors: Array<string>;
}

export function readPageMaskingOptions(
  windowRef: Window | null | undefined,
): PageMaskingOptions {
  const options: PageMaskingOptions = {
    maskAllText: false,
    blockSelectors: [],
  };

  let raw: unknown = null;

  try {
    raw = windowRef
      ? (windowRef as unknown as Record<string, unknown>)[INIT_GLOBAL]
      : null;
  } catch {
    return options;
  }

  if (!raw || typeof raw !== "object") {
    return options;
  }

  const record: Record<string, unknown> = raw as Record<string, unknown>;

  options.maskAllText = record["maskAllText"] === true;

  const selectors: unknown = record["blockSelectors"];

  if (Array.isArray(selectors)) {
    for (const selector of selectors) {
      if (options.blockSelectors.length >= MAX_PAGE_BLOCK_SELECTORS) {
        break;
      }

      if (
        typeof selector === "string" &&
        selector.trim() &&
        selector.length <= MAX_PAGE_BLOCK_SELECTOR_LENGTH
      ) {
        options.blockSelectors.push(selector.trim());
      }
    }
  }

  return options;
}

/*
 * The policy with the page's requests applied: MaskAllText when the page
 * asks for it, and the page's block selectors after the policy's. A new
 * object; the policy itself is left as it came.
 */
export function applyPageMasking<TConfig extends SessionReplayConfigResponse>(
  config: TConfig,
  page: PageMaskingOptions,
): TConfig {
  if (!page.maskAllText && page.blockSelectors.length === 0) {
    return config;
  }

  const blockSelectors: Array<string> = config.blockSelectors.slice();

  for (const selector of page.blockSelectors) {
    if (!blockSelectors.includes(selector)) {
      blockSelectors.push(selector);
    }
  }

  return {
    ...config,
    maskingMode: page.maskAllText
      ? SessionReplayMaskingMode.MaskAllText
      : config.maskingMode,
    blockSelectors: blockSelectors,
  };
}

/*
 * Whether this browser can use the selector in a list. rrweb gets every
 * selector of a list joined with commas, so one that cannot be parsed takes
 * the others with it, and so does one with an open bracket or quote: what
 * follows it ends up inside. Asked of an element that no selector names.
 */
export function isUsableSelector(selector: string): boolean {
  try {
    const page: DocumentFragment = document.createDocumentFragment();
    const element: Element = page.appendChild(document.createElement("x"));

    return page.querySelector(`${selector},*`) === element;
  } catch {
    return false;
  }
}

/*
 * The config without the selectors this browser cannot use: a typo saved
 * before the server refused one, or CSS the browser is too old for. The
 * others go on hiding what they name. What a lost one was to hide cannot be
 * told, so all it could have meant is hidden: every text for a mask
 * selector, every page for a block selector.
 */
export function applyUsableSelectors<TConfig extends LoaderConfig>(
  config: TConfig,
): TConfig {
  const isUnusable: (selector: string) => boolean = (
    selector: string,
  ): boolean => {
    return !isUsableSelector(selector);
  };
  const lostMasks: Array<string> = config.maskSelectors.filter(isUnusable);
  const lostBlocks: Array<string> = config.blockSelectors.filter(isUnusable);
  const applied: TConfig = { ...config };

  for (const selector of lostMasks) {
    debugWarn(
      "mask-selector-unreadable",
      "This browser cannot read a mask selector, so all text is masked.",
      { selector: selector },
    );
  }

  for (const selector of lostBlocks) {
    debugWarn(
      "block-selector-unreadable",
      "This browser cannot read a block selector, so no page is recorded.",
      { selector: selector },
    );
  }

  if (lostMasks.length > 0) {
    applied.maskingMode = SessionReplayMaskingMode.MaskAllText;
    // Text the page reveals is masked too, as by any mask selector inside it.
    applied.maskSelectors = ["*"];
  }

  if (lostBlocks.length > 0) {
    applied.blockSelectors = config.blockSelectors.filter(isUsableSelector);
    applied.pageRules = SESSION_REPLAY_NO_PAGE_RECORDED;

    // ExtendedConfig reads the rules here when the config came with it.
    if (config.raw) {
      applied.raw = { ...config.raw, pageRules: applied.pageRules };
    }
  }

  return applied;
}
