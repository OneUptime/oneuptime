import { PlaywrightCapabilityType } from "./RpcProtocol";

/*
 * What a synthetic monitor's script may pass to each Playwright method: the
 * one list PlaywrightCapabilityBroker goes by, and the list of the methods a
 * script may call at all.
 *
 * The broker builds every call from its method's entry here and passes on
 * nothing else, because Playwright's client lays the options over the
 * arguments before them, name by name. Passed on unread, an option could
 * replace an address, a file or a permission after it was checked, or turn
 * on what a script may not use.
 *
 * The options are the ones in the type definitions of the Playwright version
 * installed, less those in WITHHELD_OPTIONS.
 * PlaywrightMethodArguments.test.ts compares the two: an upgrade that adds an
 * option fails there with the option's name, until it is listed here or
 * withheld.
 */

/*
 * The live Playwright objects an argument may hold. A script has them only
 * as descriptors; the broker puts the object in a descriptor's place here,
 * and refuses it anywhere else.
 */
export type LiveObjects =
  | "none"
  // JS and element handles, at any depth: what a function or an event in the page is given.
  | "handles"
  // An element handle, or a list of them.
  | "elements"
  // A locator, or a list of them.
  | "locators";

export interface MethodArguments {
  // One entry for each argument before the options.
  readonly positional: ReadonlyArray<LiveObjects>;
  // The names an options object may have.
  readonly options: ReadonlyArray<string>;
}

export type MethodTable = Readonly<Record<string, MethodArguments>>;

// What a locator chain can be at: page.frameLocator() gives a frame locator.
export type LocatorChainType = "frame" | "frame-locator" | "locator" | "page";

type Options = ReadonlyArray<string>;

/*
 * Options Playwright has and a script may not use, and what its author is
 * told. An option of the same name that a method's entry lists is another
 * thing, and is fine: clearCookies has the `path` of a cookie.
 */
export const WITHHELD_OPTIONS: ReadonlyMap<string, (method: string) => string> =
  new Map<string, (method: string) => string>([
    [
      // The functions it lets a page call run in the runner, not in the script.
      "exposeFunctions",
      (method: string): string => {
        return `Playwright option 'exposeFunctions' of '${method}' is not available in synthetic monitors: a page cannot call functions of the script.`;
      },
    ],
    [
      "fullPage",
      (): string => {
        return "Full-page screenshots are not available.";
      },
    ],
    [
      "path",
      (method: string): string => {
        return `Playwright method '${method}' cannot use host paths.`;
      },
    ],
    [
      "predicate",
      (method: string): string => {
        return `Playwright method '${method}' does not accept function callbacks in synthetic monitors.`;
      },
    ],
    [
      "signal",
      (method: string): string => {
        return `Playwright option 'signal' of '${method}' is not available in synthetic monitors. Use 'timeout' instead.`;
      },
    ],
  ]);

// The options whose value is a locator, or a list of them; no other holds a live object.
export const LOCATOR_OPTIONS: ReadonlySet<string> = new Set([
  "has",
  "hasNot",
  "mask",
]);

/*
 * An entry: the live objects each argument before the options may hold - or
 * only how many there are, when they hold none - and the options.
 */
function takes(
  positional: number | ReadonlyArray<LiveObjects>,
  options: Options = [],
): MethodArguments {
  return {
    positional:
      typeof positional === "number"
        ? new Array<LiveObjects>(positional).fill("none")
        : positional,
    options,
  };
}

const TIMEOUT: Options = ["timeout"];
const CHECK: Options = [
  "force",
  "noWaitAfter",
  "position",
  "scroll",
  "timeout",
  "trial",
];
const HOVER: Options = [...CHECK, "modifiers"];
const DOUBLE_CLICK: Options = [...HOVER, "button", "delay"];
const CLICK: Options = [...DOUBLE_CLICK, "clickCount"];
const DRAG: Options = [
  "force",
  "noWaitAfter",
  "scroll",
  "sourcePosition",
  "steps",
  "targetPosition",
  "timeout",
  "trial",
];
const FILL: Options = ["force", "noWaitAfter", "timeout"];
const TYPE: Options = ["delay", "noWaitAfter", "timeout"];
const SET_FILES: Options = ["noWaitAfter", "timeout"];
const NAVIGATE: Options = ["timeout", "waitUntil"];
const ELEMENT_SCREENSHOT: Options = [
  "animations",
  "caret",
  "mask",
  "maskColor",
  "omitBackground",
  "quality",
  "scale",
  "style",
  "timeout",
  "type",
];

const FRAME_METHODS: MethodTable = {
  $: takes(1, ["strict"]),
  $$: takes(1),
  $eval: takes(["none", "none", "handles"]),
  $$eval: takes(["none", "none", "handles"]),
  addScriptTag: takes(0, ["content", "type", "url"]),
  addStyleTag: takes(0, ["content", "url"]),
  check: takes(1, [...CHECK, "strict"]),
  click: takes(1, [...CLICK, "steps", "strict"]),
  content: takes(0, ["includeShadow"]),
  dblclick: takes(1, [...DOUBLE_CLICK, "steps", "strict"]),
  dispatchEvent: takes(["none", "none", "handles"], ["strict", "timeout"]),
  dragAndDrop: takes(2, [...DRAG, "strict"]),
  evaluate: takes(["none", "handles"]),
  evaluateHandle: takes(["none", "handles"]),
  fill: takes(2, [...FILL, "strict"]),
  focus: takes(1, ["strict", "timeout"]),
  getAttribute: takes(2, ["strict", "timeout"]),
  goto: takes(1, [...NAVIGATE, "referer"]),
  hover: takes(1, [...HOVER, "strict"]),
  innerHTML: takes(1, ["strict", "timeout"]),
  innerText: takes(1, ["strict", "timeout"]),
  inputValue: takes(1, ["strict", "timeout"]),
  isChecked: takes(1, ["strict", "timeout"]),
  isDisabled: takes(1, ["strict", "timeout"]),
  isEditable: takes(1, ["strict", "timeout"]),
  isEnabled: takes(1, ["strict", "timeout"]),
  isHidden: takes(1, ["strict", "timeout"]),
  isVisible: takes(1, ["strict", "timeout"]),
  press: takes(2, [...TYPE, "strict"]),
  selectOption: takes(["none", "elements"], [...FILL, "strict"]),
  setChecked: takes(2, [...CHECK, "strict"]),
  setContent: takes(1, NAVIGATE),
  setInputFiles: takes(2, [...SET_FILES, "strict"]),
  tap: takes(1, [...HOVER, "strict"]),
  textContent: takes(1, ["strict", "timeout"]),
  title: takes(0),
  type: takes(2, [...TYPE, "strict"]),
  uncheck: takes(1, [...CHECK, "strict"]),
  waitForFunction: takes(["none", "handles"], ["polling", "timeout"]),
  waitForLoadState: takes(1, TIMEOUT),
  waitForNavigation: takes(0, [...NAVIGATE, "url"]),
  waitForSelector: takes(1, ["state", "strict", "timeout"]),
  waitForTimeout: takes(1),
  waitForURL: takes(1, NAVIGATE),
};

const PAGE_METHODS: MethodTable = {
  ...FRAME_METHODS,
  addInitScript: takes(2),
  bringToFront: takes(0),
  close: takes(0, ["reason", "runBeforeUnload"]),
  emulateMedia: takes(0, [
    "colorScheme",
    "contrast",
    "forcedColors",
    "media",
    "reducedMotion",
  ]),
  goBack: takes(0, NAVIGATE),
  goForward: takes(0, NAVIGATE),
  opener: takes(0),
  reload: takes(0, NAVIGATE),
  screenshot: takes(0, [...ELEMENT_SCREENSHOT, "clip"]),
  setDefaultNavigationTimeout: takes(1),
  setDefaultTimeout: takes(1),
  setExtraHTTPHeaders: takes(1),
  setViewportSize: takes(1),
  waitForEvent: takes(1, TIMEOUT),
  waitForRequest: takes(1, TIMEOUT),
  waitForResponse: takes(1, TIMEOUT),
};

/*
 * A locator's methods take `strict` too, though the types do not say so: a
 * script turns it off to act on the first of several matches.
 */
const LOCATOR_METHODS: MethodTable = {
  all: takes(0),
  allInnerTexts: takes(0),
  allTextContents: takes(0),
  and: takes(["locators"]),
  ariaSnapshot: takes(0, ["boxes", "depth", "mode", "timeout"]),
  blur: takes(0, ["strict", "timeout"]),
  boundingBox: takes(0, TIMEOUT),
  check: takes(0, [...CHECK, "strict"]),
  clear: takes(0, [...FILL, "strict"]),
  click: takes(0, [...CLICK, "steps", "strict"]),
  count: takes(0),
  dblclick: takes(0, [...DOUBLE_CLICK, "steps", "strict"]),
  dispatchEvent: takes(["none", "handles"], ["strict", "timeout"]),
  dragTo: takes(["locators"], [...DRAG, "strict"]),
  elementHandle: takes(0, ["state", "strict", "timeout"]),
  elementHandles: takes(0),
  evaluate: takes(["none", "handles"], TIMEOUT),
  evaluateAll: takes(["none", "handles"]),
  evaluateHandle: takes(["none", "handles"], TIMEOUT),
  fill: takes(1, [...FILL, "strict"]),
  filter: takes(0, ["has", "hasNot", "hasNotText", "hasText", "visible"]),
  focus: takes(0, ["strict", "timeout"]),
  getAttribute: takes(1, ["strict", "timeout"]),
  highlight: takes(0, ["style"]),
  hover: takes(0, [...HOVER, "strict"]),
  innerHTML: takes(0, ["strict", "timeout"]),
  innerText: takes(0, ["strict", "timeout"]),
  inputValue: takes(0, ["strict", "timeout"]),
  isChecked: takes(0, ["strict", "timeout"]),
  isDisabled: takes(0, ["strict", "timeout"]),
  isEditable: takes(0, ["strict", "timeout"]),
  isEnabled: takes(0, ["strict", "timeout"]),
  isHidden: takes(0, ["strict", "timeout"]),
  isVisible: takes(0, ["strict", "timeout"]),
  or: takes(["locators"]),
  press: takes(1, [...TYPE, "strict"]),
  pressSequentially: takes(1, [...TYPE, "strict"]),
  screenshot: takes(0, ELEMENT_SCREENSHOT),
  scrollIntoViewIfNeeded: takes(0, TIMEOUT),
  selectOption: takes(["elements"], [...FILL, "strict"]),
  selectText: takes(0, ["force", "timeout"]),
  setChecked: takes(1, [...CHECK, "strict"]),
  setInputFiles: takes(1, [...SET_FILES, "strict"]),
  tap: takes(0, [...HOVER, "strict"]),
  textContent: takes(0, ["strict", "timeout"]),
  type: takes(1, [...TYPE, "strict"]),
  uncheck: takes(0, [...CHECK, "strict"]),
  waitFor: takes(0, ["state", "strict", "timeout"]),
};

const ELEMENT_HANDLE_METHODS: MethodTable = {
  $: takes(1, ["strict"]),
  $$: takes(1),
  $eval: takes(["none", "none", "handles"]),
  $$eval: takes(["none", "none", "handles"]),
  boundingBox: takes(0),
  check: takes(0, CHECK),
  click: takes(0, [...CLICK, "steps"]),
  contentFrame: takes(0),
  dblclick: takes(0, [...DOUBLE_CLICK, "steps"]),
  dispatchEvent: takes(["none", "handles"]),
  dispose: takes(0),
  evaluate: takes(["none", "handles"]),
  evaluateHandle: takes(["none", "handles"]),
  fill: takes(1, FILL),
  focus: takes(0),
  getAttribute: takes(1),
  hover: takes(0, HOVER),
  innerHTML: takes(0),
  innerText: takes(0),
  inputValue: takes(0, TIMEOUT),
  isChecked: takes(0),
  isDisabled: takes(0),
  isEditable: takes(0),
  isEnabled: takes(0),
  isHidden: takes(0),
  isVisible: takes(0),
  ownerFrame: takes(0),
  press: takes(1, TYPE),
  screenshot: takes(0, ELEMENT_SCREENSHOT),
  scrollIntoViewIfNeeded: takes(0, TIMEOUT),
  selectOption: takes(["elements"], FILL),
  selectText: takes(0, ["force", "timeout"]),
  setChecked: takes(1, CHECK),
  setInputFiles: takes(1, SET_FILES),
  tap: takes(0, HOVER),
  textContent: takes(0),
  type: takes(1, TYPE),
  uncheck: takes(0, CHECK),
  waitForElementState: takes(1, TIMEOUT),
  waitForSelector: takes(1, ["state", "strict", "timeout"]),
};

// The methods a script may call on each kind of object.
export const PLAYWRIGHT_METHODS: Readonly<
  Record<Exclude<PlaywrightCapabilityType, "runtime">, MethodTable>
> = {
  "browser-context": {
    addCookies: takes(1),
    addInitScript: takes(2),
    clearCookies: takes(0, ["domain", "name", "path"]),
    clearPermissions: takes(0),
    cookies: takes(1),
    grantPermissions: takes(1, ["origin"]),
    newPage: takes(0, ["background"]),
    setDefaultNavigationTimeout: takes(1),
    setDefaultTimeout: takes(1),
    setExtraHTTPHeaders: takes(1),
    setGeolocation: takes(1),
    setOffline: takes(1),
    storageState: takes(0, ["credentials", "indexedDB", "opfs"]),
  },
  dialog: {
    accept: takes(1),
    dismiss: takes(0),
  },
  disposable: {
    dispose: takes(0),
  },
  "element-handle": ELEMENT_HANDLE_METHODS,
  "file-chooser": {
    setFiles: takes(1, SET_FILES),
  },
  frame: FRAME_METHODS,
  "js-handle": {
    asElement: takes(0),
    dispose: takes(0),
    evaluate: takes(["none", "handles"]),
    evaluateHandle: takes(["none", "handles"]),
    getProperties: takes(0),
    getProperty: takes(1),
    jsonValue: takes(0),
  },
  keyboard: {
    down: takes(1),
    insertText: takes(1),
    press: takes(1, ["delay"]),
    type: takes(1, ["delay"]),
    up: takes(1),
  },
  locator: LOCATOR_METHODS,
  mouse: {
    click: takes(2, ["button", "clickCount", "delay"]),
    dblclick: takes(2, ["button", "delay"]),
    down: takes(0, ["button", "clickCount"]),
    move: takes(2, ["steps"]),
    up: takes(0, ["button", "clickCount"]),
    wheel: takes(2),
  },
  page: PAGE_METHODS,
  request: {
    response: takes(0),
  },
  response: {
    body: takes(0),
    finished: takes(0),
    json: takes(0),
    securityDetails: takes(0),
    serverAddr: takes(0),
    text: takes(0),
  },
  touchscreen: {
    tap: takes(2),
  },
};

/*
 * `visible` is an option of filter() in the types; Playwright acts on it in
 * locator() as well.
 */
const LOCATOR: Options = ["has", "hasNot", "hasNotText", "hasText", "visible"];

const CHAIN_FROM_FRAME: MethodTable = {
  frameLocator: takes(1),
  getByAltText: takes(1, ["exact"]),
  getByLabel: takes(1, ["exact"]),
  getByPlaceholder: takes(1, ["exact"]),
  getByRole: takes(1, [
    "checked",
    "description",
    "disabled",
    "exact",
    "expanded",
    "includeHidden",
    "level",
    "name",
    "pressed",
    "selected",
  ]),
  getByTestId: takes(1),
  getByText: takes(1, ["exact"]),
  getByTitle: takes(1, ["exact"]),
  locator: takes(1, LOCATOR),
};

const CHAIN_FROM_FRAME_LOCATOR: MethodTable = {
  ...CHAIN_FROM_FRAME,
  first: takes(0),
  last: takes(0),
  locator: takes(["locators"], LOCATOR),
  nth: takes(1),
};

// The methods that make a locator, which a script chains without waiting for a reply.
export const LOCATOR_CHAIN_METHODS: Readonly<
  Record<LocatorChainType, MethodTable>
> = {
  frame: CHAIN_FROM_FRAME,
  "frame-locator": CHAIN_FROM_FRAME_LOCATOR,
  locator: {
    ...CHAIN_FROM_FRAME_LOCATOR,
    and: takes(["locators"]),
    filter: takes(0, LOCATOR),
    or: takes(["locators"]),
  },
  page: CHAIN_FROM_FRAME,
};
