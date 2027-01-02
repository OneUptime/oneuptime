import CommonMasking from "Common/Utils/Rum/Masking";
import UrlScrubber from "Common/Utils/Rum/UrlScrubber";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { SESSION_REPLAY_READABLE_VALUE_PATTERN } from "Common/Types/Rum/SessionReplayReadableProperties";
import { isUsableSelector } from "./PageMasking";

/*
 * The recorder's masking policy: the browser-side half of
 * Common/Utils/Rum/Masking.
 *
 * Common owns the pure string transforms (fixed-length input mask, bucketed
 * text mask, the sensitive-autocomplete token list) so both sides of the
 * wire test them once. This file owns the parts that need a live DOM: the
 * rrweb option object, and STICKY per-node sensitivity.
 *
 * Sticky sensitivity is the load-bearing idea here. A "show password"
 * toggle mutates the input's type from "password" to "text". Any policy
 * keyed on the *current* type therefore stops masking exactly when the user
 * has made their password visible. So:
 *
 *   1. Once a node has ever looked sensitive it is remembered in a WeakSet
 *      and stays masked for the life of the page.
 *   2. The type mutation ITSELF is suppressed from the event stream, so
 *      playback cannot even see that the field became a text input — which
 *      matters because a viewer who sees "type changed to text" alongside a
 *      masked value knows they are looking at a password field.
 *   3. A field is looked at when it is written into the recording, wherever
 *      on the page it sits: nothing can be recorded of a field before that,
 *      so there is no field whose reveal comes too early to be known. No
 *      listener or scan has to have run first.
 *
 * WeakSet rather than a Map keyed on rrweb node id: node ids are recycled
 * when a node is removed and re-added, and a WeakSet lets a detached node
 * be collected instead of leaking on a long-lived SPA.
 */

/*
 * Attribute keys that are dropped from a mutation targeting a sticky
 * sensitive node. "type" is the show-password toggle. "value" is dropped
 * because a page that mirrors a value into the attribute would otherwise
 * leak it despite rrweb masking the input event.
 *
 * "data-rr-is-password" is rrweb's own marker, not the page's: on a `type`
 * mutation away from password, rrweb 2.1.1 writes that attribute onto the
 * LIVE element (node_modules/rrweb/dist/rrweb.js:11918), which its mutation
 * observer then reports as a second attribute mutation on the same node in
 * the same batch. Suppressing only "type" therefore left the reveal
 * observable through the marker - a viewer who sees data-rr-is-password
 * appear next to a masked value knows exactly which field is the password,
 * which is the fact rule 2 above exists to hide.
 */
const REVEALED_PASSWORD_ATTRIBUTE: string = "data-rr-is-password";

const SUPPRESSED_STICKY_ATTRIBUTES: Array<string> = [
  "type",
  "value",
  "placeholder",
  REVEALED_PASSWORD_ATTRIBUTE,
];

/*
 * The exact rrweb maskInputOptions object, per mode.
 *
 * rrweb keys this table on HTML input *types* AND on tag names
 * (rrweb-snapshot maskInputValue: `maskInputOptions[tagName] ||
 * maskInputOptions[type]`). The `input` key is the tag-name entry and is
 * what routes EVERY input through maskInputFn whatever its type - including
 * type="hidden", which rrweb's own type list omits, and any type it has
 * never heard of. `hidden` is listed too so the intent survives a reader
 * who only checks the type keys.
 *
 * There is NO "creditcard" key in rrweb: card fields are type="text" or
 * live in a cross-origin PSP iframe. Card protection comes from routing
 * every input through maskInputFn plus maskAllText plus the autocomplete
 * heuristic in Common Masking, never from an option that does not exist.
 * Pinned by a snapshot test so a fictional key fails CI.
 */
export interface MaskInputOptionsShape {
  input: boolean;
  hidden: boolean;
  color: boolean;
  date: boolean;
  "datetime-local": boolean;
  email: boolean;
  month: boolean;
  number: boolean;
  range: boolean;
  search: boolean;
  tel: boolean;
  text: boolean;
  time: boolean;
  url: boolean;
  week: boolean;
  textarea: boolean;
  select: boolean;
  password: boolean;
}

const MASK_INPUT_OPTIONS: Readonly<MaskInputOptionsShape> = Object.freeze({
  input: true,
  hidden: true,
  color: true,
  date: true,
  "datetime-local": true,
  email: true,
  month: true,
  number: true,
  range: true,
  search: true,
  tel: true,
  text: true,
  time: true,
  url: true,
  week: true,
  textarea: true,
  select: true,
  password: true,
});

/* Selector for fields whose sensitivity we can decide without an attribute. */
const ALWAYS_SENSITIVE_SELECTOR: string =
  'input[type="password"], input[type="hidden"], [autocomplete*="password"], [autocomplete*="cc-"], [autocomplete*="one-time-code"]';

/*
 * Attribute masking under MaskAllText.
 *
 * rrweb's maskTextFn sees text NODES only; attributes are serialised
 * verbatim, and rrweb 2.1.1 has no maskAttributeFn. So `<img alt="Alice
 * Smith">`, `<a title="alice@example.com">`, `<input placeholder="Enter
 * your SSN">` and `<a href="mailto:...">` all survived a MaskAllText
 * recording and rendered in the player. These are the attributes whose
 * value is TEXT a person could read, masked with the same bucketed
 * transform as a text node.
 */
const TEXT_LIKE_ATTRIBUTES: Array<string> = [
  "alt",
  "title",
  "placeholder",
  "label",
  "aria-label",
  "aria-description",
  "aria-valuetext",
  "aria-placeholder",
  "aria-roledescription",
];

/*
 * `value` is text on these elements. On input / textarea / select it is the
 * field value, which rrweb routes through maskInputFn and the sticky
 * suppression already covers; on progress / meter / li it is a number the
 * player needs to draw the element.
 */
const VALUE_IS_TEXT_TAGS: Array<string> = ["option", "data", "button"];

/*
 * Input types whose `value` is a LABEL a person reads off the page rather
 * than something they typed. rrweb-snapshot skips maskInputValue for
 * submit and button (rrweb.js:1014), so `<input type="submit" value="Continue
 * as alice@example.com">` reached neither maskInput nor this table and
 * survived a MaskAllText recording verbatim. reset is the same shape.
 */
const VALUE_IS_LABEL_INPUT_TYPES: Array<string> = ["submit", "button", "reset"];

/*
 * `<meta name="description" content="Invoices for Alice Hartwell">` is page
 * text by another route, and slimDOMOptions keeps description/keywords and
 * every custom meta (frameworks bootstrap from them). The tag has no text
 * node, so rrweb's maskTextFn never sees it.
 */
const CONTENT_IS_TEXT_TAGS: Array<string> = ["meta"];

/*
 * A data-* value that is a short token, not text. Frameworks drive CSS
 * attribute selectors off these (`[data-state="open"]`, `[data-theme]`),
 * so masking them would break the replay's LAYOUT rather than protect
 * anything; a value with whitespace, an @, or real length is free text and
 * is masked. A short pseudonymous id survives, which URL scrubbing already
 * accepts for path segments under 32 characters. The same shape a listed
 * event property's value keeps under Mask all text (issue #7501).
 */
const DATA_ATTRIBUTE_TOKEN_PATTERN: RegExp =
  SESSION_REPLAY_READABLE_VALUE_PATTERN;

/* Links that carry the contact detail in the URL itself. */
const CONTACT_HREF_PATTERN: RegExp = /^(mailto|tel|sms|callto|facetime):/i;

/* Elements whose href is a navigation the player never follows. */
const LINK_TAGS: Array<string> = ["a", "area"];

/* The attributes that maskAttributeValue looks at, beside every data-*. */
const READABLE_ATTRIBUTES: Array<string> = [
  ...TEXT_LIKE_ATTRIBUTES,
  "value",
  "content",
  "srcdoc",
  "href",
];

const ABSOLUTE_HTTP_URL_PATTERN: RegExp = /^https?:\/\//i;

/* In an image, the tag is in lower case. */
const STYLE_TAG_PATTERN: RegExp = /^style$/i;

/*
 * What an error's stack is kept of under MaskAllText: the kind of error that
 * V8 opens it with, and the lines that say where in the code it was, as V8
 * writes them and as Firefox and Safari do. Whatever else is in it is text.
 */
const ERROR_NAME_PATTERN: RegExp = /^\w*(?:Error|Exception)(?=:|$)/;
const V8_FRAME_PATTERN: RegExp =
  /^\s+at (?:[^(]* \(.*|(?:async )?\S*)(?::\d+:\d+|<anonymous>|native|index \d+|:0x[\da-f]+)\)?$/;
const OTHER_FRAME_PATTERN: RegExp =
  /^(?:[^@]*@)?(?:(?:blob:)?[a-z][\w+.-]*:\/\/.*:\d+:\d+|\[\w+ code\])$/i;

/* rrweb-snapshot NodeType.Element and NodeType.Text. */
const SERIALIZED_ELEMENT_NODE: number = 2;
const SERIALIZED_TEXT_NODE: number = 3;

/* The DOM's own numbers, for nodes that are no instance of this window's. */
const ELEMENT_NODE: number = 1;
const SHADOW_ROOT_NODE: number = 11;

/* The form fields, whose value is what they hold now and not their markup. */
const FIELD_TAGS: Array<string> = ["input", "textarea", "select"];

/* Ticked rather than typed into: their value is one the page wrote. */
const TICKED_INPUT_TYPES: Array<string> = ["radio", "checkbox"];

/* rrweb's list of which node of the page each id in its events stands for. */
export interface PageNodes {
  getNode: (id: number) => Node | null;
  getId: (node: Node | null) => number;
}

/*
 * The one way to let text through MaskAllText: an element carrying this
 * class, and the text inside it, unless something closer asks for masking.
 *
 * MaskAllText masks every text node on the page, which is right for a page
 * that shows other people's data and leaves a recording nobody can follow:
 * every button, heading and menu is a row of placeholders too. A page that
 * knows which words are its own interface - OneUptime's Dashboard marks its
 * buttons, headings, menus and labels (issue #6834) - puts this class on
 * them, and only those words are recorded as written. Everything else,
 * names and emails and whatever was typed among them, stays masked.
 *
 * Deliberately narrow:
 *
 *   - only under MaskAllText; in the other modes text is masked only where
 *     a mask selector asks, and a mask selector always wins;
 *   - never inside a form control: an input's value is maskInput's to
 *     decide, and an option's or a textarea's text is somebody's data;
 *   - `.oneuptime-mask` (or a policy mask selector) on the element or on
 *     any element between it and the revealed one masks again, so a heading
 *     can reveal "Edit" and mask the monitor's name inside it;
 *   - text only: attributes (alt, title, aria-label, placeholder) keep
 *     their MaskAllText masking, and a click keeps no label.
 */
export const UNMASK_CLASS_NAME: string = "oneuptime-unmask";

/* Every text in it is masked, in every mode, and the value of every field. */
export const MASK_CLASS_NAME: string = "oneuptime-mask";

/* What the visitor enters in it is not recorded. */
export const IGNORE_CLASS_NAME: string = "oneuptime-ignore";

/* An element the visitor writes in, with no field of a form in it. */
const EDITOR_SELECTOR: string =
  '[contenteditable]:not([contenteditable="false"])';

/* In a list a page draws itself, a copy of the option that is picked. */
const PICKED_OPTION_SELECTOR: string = "selectedcontent";

const FORM_CONTROL_SELECTOR: string = "input, textarea, select, option";

/*
 * What is asked of the recording of one place on the page, by an element
 * there or by any element around it.
 */
interface Region {
  /* MASK_CLASS_NAME, or a mask selector. */
  isMasked: boolean;

  /* IGNORE_CLASS_NAME. */
  isIgnored: boolean;

  /* An editor: the text in it is what the visitor wrote. */
  isWritten: boolean;
}

/* What is known so far of the regions of a page, while one event is read. */
type Regions = Map<Node, Region>;

const PLAIN_REGION: Region = {
  isMasked: false,
  isIgnored: false,
  isWritten: false,
};

const UNKNOWN_REGION: Region = {
  isMasked: true,
  isIgnored: true,
  isWritten: true,
};

/* Asked of the prototype: a form with a field called "matches" has its own. */
function isMatch(element: Element, selector: string): boolean {
  return Element.prototype.matches.call(element, selector);
}

export default class Masking {
  private readonly maskingMode: SessionReplayMaskingMode;
  private readonly maskSelectors: Array<string>;
  private readonly page: PageNodes | null;

  /* The mask class and the mask selectors, and all that makes a region. */
  private readonly maskedSelector: string;
  private readonly regionSelector: string;

  /*
   * Nodes that were EVER sensitive. Never removed from: that is the whole
   * point of the word sticky.
   */
  private readonly stickyNodes: WeakSet<Node> = new WeakSet<Node>();

  /* Those of them that were ever a password, and so are recorded as one. */
  private readonly passwordNodes: WeakSet<Node> = new WeakSet<Node>();

  /*
   * Elements that were ever an editor. One that is locked, while it is saved
   * or for good, still holds what was written in it.
   */
  private readonly editors: WeakSet<Node> = new WeakSet<Node>();

  /*
   * Given the page, what cannot be found on it is taken to be where
   * everything is asked for. Without it, only what the mode says of a whole
   * page is known.
   */
  public constructor(
    maskingMode: SessionReplayMaskingMode,
    maskSelectors: Array<string>,
    page: PageNodes | null = null,
  ) {
    this.maskingMode = maskingMode;
    this.maskSelectors = maskSelectors;
    this.page = page;
    this.maskedSelector = [`.${MASK_CLASS_NAME}`]
      .concat(maskSelectors.filter(isUsableSelector))
      .join(",");
    this.regionSelector = `.${IGNORE_CLASS_NAME},[contenteditable],${PICKED_OPTION_SELECTOR},${this.maskedSelector}`;
  }

  public static getMaskInputOptions(): Readonly<MaskInputOptionsShape> {
    return MASK_INPUT_OPTIONS;
  }

  public isMaskAllText(): boolean {
    return this.maskingMode === SessionReplayMaskingMode.MaskAllText;
  }

  /*
   * The one mode that lets an ordinary input value through. Every other
   * mode masks every input, so this is the only place the value argument
   * of maskInput is ever returned.
   */
  public isMaskSensitiveInputsOnly(): boolean {
    return (
      this.maskingMode === SessionReplayMaskingMode.MaskSensitiveInputsOnly
    );
  }

  /*
   * rrweb's maskInputFn. Called with the current value and the element.
   *
   * Every input reaches this function in EVERY mode (the `input` tag key in
   * MASK_INPUT_OPTIONS, see getRrwebMaskingOptions), so it is the single
   * place that decides whether a value survives. Leaving the decision to
   * rrweb's type-keyed table would key it on the input's current type,
   * which a "show password" toggle mutates - the exact bug the sticky
   * WeakSet exists to prevent.
   *
   * When a value is masked the returned mask is constant-width: returning
   * anything derived from the real value, including its length, is the
   * length-oracle bug this module exists to avoid.
   */
  public maskInput = (value: string, element: HTMLElement): string => {
    const isMasked: boolean = this.isFieldMasked(element);

    const type: string = (element.getAttribute("type") || "").toLowerCase();

    /*
     * File inputs are blanked in every mode, sensitive or not: their DOM
     * value is "C:\fakepath\<real filename>" and filenames are routinely
     * personal ("passport-scan.pdf").
     */
    if (type === "file") {
      return CommonMasking.maskFileInputValue();
    }

    /*
     * Hidden inputs are masked in every mode. Nobody sees them on the page,
     * so nothing is lost from the replay, and what they hold - CSRF tokens,
     * user ids, pre-filled emails, order totals - is exactly what a viewer
     * must not be able to read out of a recording.
     */
    if (type === "hidden") {
      return CommonMasking.maskInputValue();
    }

    return isMasked ? CommonMasking.maskInputValue() : value;
  };

  /*
   * Is what this form field holds masked: by what the field is, by the mode,
   * or by where on the page it is? Without the last, the mask class and
   * "Additional mask selectors" would do nothing to input VALUES under the
   * default mode, which is exactly where a customer reaches for them.
   */
  public isFieldMasked(field: Element, known?: Region): boolean {
    if (this.markIfSensitive(field) || !this.isMaskSensitiveInputsOnly()) {
      return true;
    }

    const region: Region = known || this.regionOf(field);

    return region.isMasked || region.isIgnored;
  }

  /*
   * The mask class and the application's mask selectors, as one selector.
   * Read by the ClickRecorder, which has to answer a question regionOf
   * cannot: does this element CONTAIN a masked one?
   */
  public getMaskedSelector(): string {
    return this.maskedSelector;
  }

  /*
   * What is asked of this place on the page, by the node itself and by all
   * that is around it.
   *
   * It climbs node by node because closest() ends at the shadow root or the
   * frame it is asked in, and what an element asks holds for those inside it
   * too. `known` is shared by all the changes that one event tells of, which
   * are mostly close to each other.
   *
   * A node that is not on the page cannot be placed. Nor can one in a form
   * with a field called "parentNode", which would send the climb in circles:
   * it ends at the first node it has been at.
   */
  private regionOf(node: Node | null, known: Regions = new Map()): Region {
    const path: Array<Node> = [];
    let current: Node | null = node;
    let region: Region = this.page ? UNKNOWN_REGION : PLAIN_REGION;

    while (current && current !== document && !known.has(current)) {
      known.set(current, region);
      path.push(current);
      current = Masking.nodeAround(current);
    }

    if (current) {
      region = known.get(current) || this.regionIn(current, PLAIN_REGION);
    }

    for (const inner of path.reverse()) {
      region = this.regionIn(inner, region);
      known.set(inner, region);
    }

    return region;
  }

  /* What is asked around a node, without what it asks itself. */
  private regionAround(node: Node | null, known?: Regions): Region {
    return node === document
      ? PLAIN_REGION
      : this.regionOf(node && Masking.nodeAround(node), known);
  }

  /* The parent, the host of a shadow root, or the frame a document is in. */
  private static nodeAround(node: Node): Node | null {
    if (node.parentNode) {
      return node.parentNode;
    }

    if (node.nodeType === SHADOW_ROOT_NODE) {
      return (node as ShadowRoot).host || null;
    }

    const view: Window | null = (node as Document).defaultView || null;

    return view && view.frameElement;
  }

  /* What holds inside a node, given what holds around it. */
  private regionIn(node: Node, around: Region): Region {
    if (node.nodeType !== ELEMENT_NODE) {
      /* A frame can be an editor as a whole, and so can the page. */
      return (node as Document).designMode === "on"
        ? { ...around, isWritten: true }
        : around;
    }

    const element: Element = node as Element;

    if (!this.editors.has(element) && !isMatch(element, this.regionSelector)) {
      return around;
    }

    const list: Element | null = isMatch(element, PICKED_OPTION_SELECTOR)
      ? element.closest("select")
      : null;

    return {
      isMasked:
        around.isMasked ||
        isMatch(element, this.maskedSelector) ||
        (list !== null && this.isFieldMasked(list)),
      isIgnored: around.isIgnored || isMatch(element, `.${IGNORE_CLASS_NAME}`),
      isWritten: around.isWritten || this.isEditor(element),
    };
  }

  private isEditor(element: Element): boolean {
    if (isMatch(element, EDITOR_SELECTOR)) {
      this.editors.add(element);
    }

    return this.editors.has(element);
  }

  /*
   * Is the text of a region hidden? MaskAllText is not asked: it hides every
   * text, but for what isRevealed finds.
   */
  private isTextHidden(region: Region): boolean {
    return region.isMasked || (region.isWritten && this.hidesWriting(region));
  }

  /* What is written in an editor is as private as what is typed in a field. */
  private hidesWriting(region: Region): boolean {
    return region.isIgnored || !this.isMaskSensitiveInputsOnly();
  }

  /* Is the text that an element holds hidden? See isTextHidden. */
  public hidesTextOf(element: Element): boolean {
    return this.isTextHidden(this.regionOf(element));
  }

  /*
   * Are the texts in an element's own attributes hidden? An editor's are the
   * page's words, and not among what the visitor wrote.
   */
  public hidesAttributesOf(element: Element | null): boolean {
    const around: Region = this.regionAround(element);

    return (
      this.isTextHidden(around) ||
      (element !== null && this.regionIn(element, around).isMasked)
    );
  }

  /* Is there something the visitor wrote, and the mode hides, in an element? */
  public hasHiddenWritingIn(element: Element): boolean {
    return (
      !this.isMaskSensitiveInputsOnly() &&
      Array.from(element.querySelectorAll("*")).some(
        (inner: Element): boolean => {
          return this.isEditor(inner);
        },
      )
    );
  }

  /* rrweb's maskTextFn. element is null for detached text nodes. */
  public maskText = (text: string, element: HTMLElement | null): string => {
    if (element) {
      this.markIfSensitive(element);

      if (this.isRevealed(element)) {
        return text;
      }
    }

    return CommonMasking.maskText(text);
  };

  /*
   * Whether text directly inside this element is the page's own interface,
   * marked with UNMASK_CLASS_NAME, and so recorded as written under
   * MaskAllText. See UNMASK_CLASS_NAME for the rules; every lookup is
   * guarded, because this runs inside rrweb's serializer on the host page.
   */
  public isRevealed(element: Element): boolean {
    if (!this.isMaskAllText()) {
      return false;
    }

    try {
      const revealed: Element | null = element.closest(`.${UNMASK_CLASS_NAME}`);

      if (
        !revealed ||
        element.closest(FORM_CONTROL_SELECTOR) ||
        this.regionOf(element).isWritten
      ) {
        return false;
      }

      /*
       * From the text's element up to the revealed one, inclusive: a mask
       * on any of them is closer to the text than the reveal, so it wins.
       */
      let current: Element | null = element;

      while (current) {
        if (isMatch(current, this.maskedSelector)) {
          return false;
        }

        if (current === revealed) {
          return true;
        }

        current = current.parentElement;
      }
    } catch {
      /* Masked, as everything is when in doubt. */
    }

    return false;
  }

  /*
   * Remember a node as sensitive if it looks sensitive right now. Safe to
   * call repeatedly and on any element; non-form elements simply never
   * match.
   */
  public markIfSensitive(element: HTMLElement | Element): boolean {
    if (Masking.isPassword(element)) {
      this.passwordNodes.add(element);
    }

    if (this.stickyNodes.has(element)) {
      return true;
    }

    if (!Masking.isCurrentlySensitive(element)) {
      return false;
    }

    this.stickyNodes.add(element);

    return true;
  }

  public isSticky(node: Node | null): boolean {
    if (!node) {
      return false;
    }

    return this.stickyNodes.has(node);
  }

  /*
   * Is this element sensitive by its CURRENT attributes? Only ever used to
   * decide whether to ADD to the sticky set - never to decide that a node
   * has stopped being sensitive.
   */
  public static isCurrentlySensitive(element: Element): boolean {
    const tagName: string = element.tagName
      ? element.tagName.toLowerCase()
      : "";

    /* A list as well as what is typed: a card's expiry is often two lists. */
    if (!FIELD_TAGS.includes(tagName)) {
      return false;
    }

    if (Masking.isPassword(element)) {
      return true;
    }

    const type: string = (element.getAttribute("type") || "").toLowerCase();

    /*
     * Sticky as well as masked: a hidden field later mutated to type="text"
     * (a "show details" toggle, a form builder's debug mode) must not start
     * leaking the value it held while hidden.
     */
    if (type === "hidden") {
      return true;
    }

    const autocomplete: string = element.getAttribute("autocomplete") || "";

    return CommonMasking.isStickySensitiveAutocomplete(autocomplete);
  }

  /*
   * A password field, shown or not: rrweb leaves its own attribute on one
   * whose type the page changed (see SUPPRESSED_STICKY_ATTRIBUTES).
   */
  private static isPassword(element: Element): boolean {
    return (
      CommonMasking.isAlwaysSensitiveInputType(
        element.getAttribute("type") || "",
      ) || element.hasAttribute(REVEALED_PASSWORD_ATTRIBUTE)
    );
  }

  /*
   * Pre-mark every currently sensitive field in a document.
   *
   * Run at init, for the time until rrweb takes its first snapshot: on a
   * page that is still loading that can be a while, and a password shown
   * and typed in it meanwhile must not be a text field by then. From the
   * snapshot on, a field is marked as it is recorded (sanitiseField).
   */
  public markSensitiveFieldsIn(root: ParentNode): number {
    let marked: number = 0;

    let elements: Array<Element> = [];

    try {
      elements = Array.prototype.slice.call(
        root.querySelectorAll(ALWAYS_SENSITIVE_SELECTOR),
      ) as Array<Element>;
    } catch {
      /*
       * An invalid selector cannot happen for the constant above, but
       * querySelectorAll on a detached or cross-document root can throw.
       * Failing to mark is worse than throwing into the host page, so this
       * degrades quietly and the per-node checks still apply.
       */
      return 0;
    }

    for (const element of elements) {
      if (this.markIfSensitive(element)) {
        marked++;
      }
    }

    return marked;
  }

  /*
   * Strip attributes that would leak a sticky sensitive field's state, or
   * which option of a masked list is picked: a page can write that into its
   * markup, and rrweb leaves it out of a snapshot only.
   *
   * Returns a NEW attribute record, or null when nothing survives, so the
   * caller can drop the mutation entry entirely rather than emit an empty
   * one.
   */
  public sanitiseAttributeMutation(
    node: Node | null,
    attributes: Record<string, unknown>,
  ): Record<string, unknown> | null {
    /* By its type: an element in a frame is no instance of this Element. */
    const element: Element | null =
      node && node.nodeType === ELEMENT_NODE ? (node as Element) : null;

    if (element) {
      /*
       * Mark before filtering: a node whose type is being mutated TO
       * something sensitive must become sticky on the way in, not only on
       * the way out.
       */
      this.markIfSensitive(element);
    }

    const tagName: string =
      element && element.tagName ? element.tagName.toLowerCase() : "";

    const list: Element | null =
      element && tagName === "option" ? element.closest("select") : null;
    const suppressed: Array<string> =
      list && this.isFieldMasked(list)
        ? ["selected"]
        : this.isSticky(node)
          ? SUPPRESSED_STICKY_ATTRIBUTES
          : [];

    if (suppressed.length === 0) {
      return this.maskChangedAttributes(element, tagName, attributes);
    }

    const kept: Record<string, unknown> = {};
    let keptCount: number = 0;

    for (const key of Object.keys(attributes)) {
      if (suppressed.includes(key.toLowerCase())) {
        continue;
      }

      kept[key] = attributes[key];
      keptCount++;
    }

    return keptCount > 0
      ? this.maskChangedAttributes(element, tagName, kept)
      : null;
  }

  private maskChangedAttributes(
    element: Element | null,
    tagName: string,
    attributes: Record<string, unknown>,
  ): Record<string, unknown> {
    /* Most changes are to a class or a style: no need to look at the page. */
    return this.maskAttributes(
      tagName,
      attributes,
      this.isMaskAllText() ||
        (Object.keys(attributes).some(Masking.isReadableAttribute) &&
          this.hidesAttributesOf(element)),
    );
  }

  /*
   * Mask the text-like attributes of one element's attribute record under
   * MaskAllText, and in the other two modes where the page asks for its text
   * to be masked. Elsewhere those two record page text verbatim by policy,
   * and so they do these. Returns the SAME object when nothing changed (so
   * callers can keep an identity check), a copy otherwise.
   *
   * `tagName` is "" when the caller does not know the element (a mutation
   * whose node the mirror no longer has); the tag-specific rules then err
   * toward masking.
   */
  public maskAttributes(
    tagName: string,
    attributes: Record<string, unknown>,
    isHidden: boolean = this.isMaskAllText(),
  ): Record<string, unknown> {
    if (!isHidden) {
      return attributes;
    }

    let masked: Record<string, unknown> | null = null;

    for (const key of Object.keys(attributes)) {
      const value: unknown = attributes[key];

      if (typeof value !== "string" || !value) {
        continue;
      }

      const replacement: string | null = Masking.maskAttributeValue(
        tagName,
        key,
        value,
        attributes,
      );

      if (replacement === null || replacement === value) {
        continue;
      }

      if (!masked) {
        masked = { ...attributes };
      }

      masked[key] = replacement;
    }

    return masked || attributes;
  }

  private static isReadableAttribute(this: void, name: string): boolean {
    const key: string = name.toLowerCase();

    return READABLE_ATTRIBUTES.includes(key) || key.startsWith("data-");
  }

  /*
   * The replacement for one attribute, or null to leave it alone. Pure and
   * static so the rule is testable without a DOM.
   *
   * `attributes` is the element's whole serialised attribute record, when
   * the caller has it: an input's `value` is a label or a typed value
   * depending on its `type`, and that cannot be decided from the one
   * attribute alone.
   */
  public static maskAttributeValue(
    tagName: string,
    name: string,
    value: string,
    attributes?: Record<string, unknown>,
  ): string | null {
    const key: string = name.toLowerCase();
    const tag: string = tagName.toLowerCase();

    if (TEXT_LIKE_ATTRIBUTES.includes(key)) {
      return CommonMasking.maskText(value);
    }

    if (key === "value" && (tag === "" || VALUE_IS_TEXT_TAGS.includes(tag))) {
      return CommonMasking.maskText(value);
    }

    /*
     * A submit or button input's value is the button's LABEL, not something
     * the user typed, which is why rrweb-snapshot skips maskInputValue for
     * those two types (rrweb.js:1014) - and why nothing else masked
     * `<input type="submit" value="Continue as alice@example.com">`. What
     * any other input holds is maskInput's to decide, asked by rrweb or by
     * sanitiseField below; an absent type is a text input, so it is left
     * alone here.
     */
    if (
      key === "value" &&
      tag === "input" &&
      attributes &&
      typeof attributes["type"] === "string" &&
      VALUE_IS_LABEL_INPUT_TYPES.includes(
        (attributes["type"] as string).toLowerCase(),
      )
    ) {
      return CommonMasking.maskText(value);
    }

    if (
      key === "content" &&
      (tag === "" || CONTENT_IS_TEXT_TAGS.includes(tag))
    ) {
      return CommonMasking.maskText(value);
    }

    if (key.startsWith("data-")) {
      return DATA_ATTRIBUTE_TOKEN_PATTERN.test(value)
        ? null
        : CommonMasking.maskText(value);
    }

    /*
     * An inline document is markup, and markup is text. The player renders
     * an empty frame in its place - which is what it renders for every
     * cross-origin iframe already.
     */
    if (key === "srcdoc") {
      return "";
    }

    if (key === "href" && (tag === "" || LINK_TAGS.includes(tag))) {
      return Masking.maskHref(value);
    }

    /*
     * src, srcset and poster stay: the player needs them to draw the image,
     * and an image URL is a reference rather than readable text. A query
     * string on one can carry a signed token, which is a known limit of the
     * MaskAllText promise and is documented as such.
     */
    return null;
  }

  /*
   * A link's destination is text when it IS the contact detail (mailto:,
   * tel:) and a URL otherwise. URLs go through the same scrubber as every
   * other URL the recorder emits; links are never followed in the player, so
   * nothing structural is lost. Fragment-only and javascript: hrefs are left
   * alone - one is an anchor id, the other is code.
   */
  public static maskHref(value: string): string | null {
    const match: RegExpMatchArray | null = value.match(CONTACT_HREF_PATTERN);

    if (match) {
      return `${(match[1] || "").toLowerCase()}:[redacted]`;
    }

    if (ABSOLUTE_HTTP_URL_PATTERN.test(value) || value.startsWith("/")) {
      return UrlScrubber.scrub(value);
    }

    return null;
  }

  /*
   * Walk a serialised rrweb node tree - a FullSnapshot's `node`, or the
   * `node` of each mutation `adds` entry - and put right, in place, what
   * rrweb wrote as the page's markup has it: a form field's value, in every
   * mode, and the texts and the text-like attributes that are to be masked.
   * Depth-bounded iteration rather than recursion: a deep document must not
   * blow the stack inside rrweb's emit.
   *
   * Returns how many attributes were rewritten.
   */
  public sanitiseSerializedNode(root: unknown, known?: Regions): number {
    if (!root || typeof root !== "object") {
      return 0;
    }

    let rewritten: number = 0;
    const live: Node | null = this.findNode(
      (root as Record<string, unknown>)["id"],
    );

    /* Each with the node of the page it is in, and the region that is. */
    const stack: Array<[Record<string, unknown>, Node | null, Region]> = [
      [
        root as Record<string, unknown>,
        live && live.parentNode,
        this.regionAround(live, known),
      ],
    ];

    while (stack.length > 0) {
      const [node, parent, around]: [
        Record<string, unknown>,
        Node | null,
        Region,
      ] = stack.pop()!;

      if (node["type"] === SERIALIZED_TEXT_NODE) {
        this.sanitiseText(node, "textContent", parent, around);
        continue;
      }

      const element: Node | null = this.findNode(node["id"]);
      const region: Region = element ? this.regionIn(element, around) : around;

      if (
        node["type"] === SERIALIZED_ELEMENT_NODE &&
        node["attributes"] &&
        typeof node["attributes"] === "object"
      ) {
        const attributes: Record<string, unknown> = node[
          "attributes"
        ] as Record<string, unknown>;
        const tagName: string =
          typeof node["tagName"] === "string" ? node["tagName"] : "";

        if (FIELD_TAGS.includes(tagName)) {
          rewritten += this.sanitiseField(
            element as HTMLInputElement | null,
            node,
            attributes,
            region,
          );
        }

        const isHidden: boolean =
          this.isMaskAllText() || region.isMasked || this.isTextHidden(around);
        const masked: Record<string, unknown> = isHidden
          ? this.maskAttributes(tagName, attributes, true)
          : attributes;

        if (masked !== attributes) {
          for (const key of Object.keys(masked)) {
            if (masked[key] !== attributes[key]) {
              rewritten++;
            }
          }

          node["attributes"] = masked;
        }
      }

      const children: unknown = node["childNodes"];

      if (Array.isArray(children)) {
        for (const child of children) {
          if (child && typeof child === "object") {
            stack.push([child as Record<string, unknown>, element, region]);
          }
        }
      }
    }

    return rewritten;
  }

  private findNode(id: unknown): Node | null {
    return this.page && this.page.getNode(id as number);
  }

  /*
   * A text as rrweb tells of it, added or changed. rrweb asks maskText about
   * those that closest() finds to be in a masked element. That leaves out the
   * text a shadow root holds itself, which is in no element, and all that
   * closest() does not see: see regionOf.
   */
  private sanitiseText(
    text: Record<string, unknown>,
    key: string,
    parent: Node | null,
    region: Region,
  ): void {
    const isHidden: boolean = this.isMaskAllText()
      ? !parent || parent.nodeType !== ELEMENT_NODE
      : this.isTextHidden(region);

    /* What a style sheet says is how the page looks. */
    if (
      isHidden &&
      text[key] &&
      !(parent && STYLE_TAG_PATTERN.test(parent.nodeName))
    ) {
      text[key] = CommonMasking.maskText(text[key] as string);
    }
  }

  /*
   * A serialised form field, made to say what the field holds now.
   *
   * rrweb copies the markup's attributes first and puts what maskInput made
   * of the live value over `value` only while there is a live value. So a
   * field the visitor had emptied - and a date or a number the browser could
   * not read, which it shows as empty - went out with the value the page was
   * written with, past maskInput and in every mode, and an emptied textarea
   * with the text it was written with. Such a field is empty, and is
   * recorded empty. So is one the page no longer has: what it holds cannot
   * be told.
   *
   * Nor does rrweb ask about the value of a box or a circle to tick. It is an
   * answer the page wrote, as private as one that is typed.
   *
   * This is also where a field is first looked at, whether it has a value to
   * ask maskInput about or not, so that a password is known to be one before
   * the visitor can have it shown. One that is being shown is recorded as
   * the password field it was: the change of its type is not in the stream,
   * and a later snapshot does not tell of it either.
   *
   * Returns how many attributes were rewritten.
   */
  private sanitiseField(
    field: HTMLInputElement | null,
    node: Record<string, unknown>,
    attributes: Record<string, unknown>,
    region: Region,
  ): number {
    let value: unknown = "";

    if (field) {
      const isMasked: boolean = this.isFieldMasked(field, region);

      if (this.passwordNodes.has(field)) {
        attributes["type"] = "password";
      }

      if (field.value) {
        value =
          isMasked && TICKED_INPUT_TYPES.includes(field.type)
            ? CommonMasking.maskInputValue()
            : attributes["value"];
      }

      /* A tick is entered too: where that is ignored, the page's own stays. */
      if (region.isIgnored && !field.defaultChecked) {
        delete attributes["checked"];
      }
    }

    delete attributes[REVEALED_PASSWORD_ATTRIBUTE];

    if (node["tagName"] === "textarea") {
      /* rrweb writes a textarea's text out only when it found no value. */
      node["childNodes"] = [];
    }

    if (!attributes["value"] || attributes["value"] === value) {
      return 0;
    }

    attributes["value"] = value;

    return 1;
  }

  /*
   * The two event shapes the recorder hands over. A FullSnapshot carries
   * `data.node`; a mutation carries `data.adds[]`, each with a `node`, and
   * the `data.texts[]` that changed. Everything else is left alone. Returns
   * how many attributes were rewritten, for tests and diagnostics.
   */
  public sanitiseEventData(data: Record<string, unknown>): number {
    const known: Regions = new Map<Node, Region>();
    let rewritten: number = 0;

    if (data["node"] && typeof data["node"] === "object") {
      rewritten += this.sanitiseSerializedNode(data["node"], known);
    }

    const adds: unknown = data["adds"];

    if (Array.isArray(adds)) {
      for (const add of adds) {
        if (add && typeof add === "object") {
          rewritten += this.sanitiseSerializedNode(
            (add as Record<string, unknown>)["node"],
            known,
          );
        }
      }
    }

    const texts: unknown = data["texts"];

    if (Array.isArray(texts)) {
      data["texts"] = texts.filter((text: Record<string, unknown>): boolean => {
        const node: Node | null = this.findNode(text["id"]);
        const parent: Node | null = node && node.parentNode;

        this.sanitiseText(text, "value", parent, this.regionOf(parent, known));

        /*
         * A textarea's text is its value. rrweb reports a change of it as
         * one, through maskInput; the change of the text node beside it is
         * the same words with nothing masked.
         */
        return !parent || parent.nodeName !== "TEXTAREA";
      });
    }

    return rewritten;
  }

  /*
   * What a field was given. rrweb asks maskInput about what is typed and what
   * is picked from a list. A box or a circle that is ticked, and the others
   * of its group, it tells of with the value the page wrote.
   *
   * Returns false for a field where what is entered is ignored: nothing is
   * to be recorded of it. rrweb's own ignoreClass looks at the field alone,
   * and the class is mostly put around a whole form.
   */
  public sanitiseInput(data: Record<string, unknown>): boolean {
    const field: Element | null = this.findField(data["id"] as number);

    if (!field || this.regionOf(field).isIgnored) {
      return false;
    }

    if (data["text"] && this.isFieldMasked(field)) {
      data["text"] = CommonMasking.maskInputValue();
    }

    return true;
  }

  /*
   * rrweb loses a view that the page puts in its own place again
   * (replaceChildren), while the player keeps it under the id it had. Its
   * fields are still found among the page's. A field that is nowhere, the
   * player has not got either.
   */
  private findField(id: number): Element | null {
    const field: Node | null = this.findNode(id);

    if (field || id < 0) {
      return field as Element | null;
    }

    return (
      Array.from(document.querySelectorAll(FIELD_TAGS.join())).find(
        (candidate: Element): boolean => {
          return this.page !== null && this.page.getId(candidate) === id;
        },
      ) || null
    );
  }

  /*
   * Mask a console argument through the same transform as a text node, so
   * console.error("order for alice@example.com failed") cannot be the hole
   * in an otherwise fully masked recording.
   */
  public maskConsoleArgument(value: string): string {
    if (!this.isMaskAllText()) {
      return value;
    }

    return CommonMasking.maskText(value);
  }

  /*
   * An error's stack, without the error's message where that is masked. In V8
   * (Chrome, Edge) the stack opens with the name and the whole message, and a
   * library can build one like that anywhere, so it is not asked whether the
   * message is there: a line stays when it is a frame.
   */
  public maskStack(stack: string): string {
    if (!this.isMaskAllText()) {
      return stack;
    }

    const name: RegExpMatchArray | null = stack.match(ERROR_NAME_PATTERN);

    return [
      ...(name || []),
      ...stack.split("\n").filter((line: string): boolean => {
        return V8_FRAME_PATTERN.test(line) || OTHER_FRAME_PATTERN.test(line);
      }),
    ].join("\n");
  }

  /*
   * The selector rrweb uses to decide which text nodes to mask.
   *
   * NOTE: rrweb 2.1.1 has NO maskAllText record option, despite what most
   * write-ups (and this feature's own design doc) claim. Text masking is
   * driven entirely by maskTextClass and maskTextSelector, and rrweb resolves
   * the selector with element.closest(), so "*" matches every element and is
   * the supported way to express mask-everything. Passing a non-existent
   * option would have silently recorded every page in plaintext.
   *
   * Returns a possibly-empty string; the caller must omit the rrweb option
   * entirely when it is empty, because an empty selector throws inside
   * querySelector.
   */
  public getMaskTextSelector(): string {
    if (this.isMaskAllText()) {
      return "*";
    }

    return this.maskSelectors.join(",");
  }

  /*
   * The masking half of the rrweb option object. Kept here so the Recorder
   * does not have to know how policy selectors map onto rrweb option names.
   */
  public getRrwebMaskingOptions(): {
    maskAllInputs: boolean;
    maskInputOptions: Readonly<MaskInputOptionsShape>;
    maskTextClass: string;
    maskTextSelector: string;
    ignoreClass: string;
  } {
    return {
      /*
       * FALSE, in every mode - and that is what routes every input through
       * maskInputFn. rrweb's record() DISCARDS the maskInputOptions it was
       * handed whenever maskAllInputs is true and substitutes its own
       * type-keyed table (rrweb.js:14279), which has no entry for
       * type="hidden" or for the tag name: with `true`, hidden inputs never
       * reached maskInput and their values went out verbatim in every mode.
       * With `false`, rrweb uses MASK_INPUT_OPTIONS as given, whose `input`
       * key matches every <input> by tag name. maskInput above is what then
       * decides; see its header.
       */
      maskAllInputs: false,
      maskInputOptions: MASK_INPUT_OPTIONS,
      maskTextClass: MASK_CLASS_NAME,
      maskTextSelector: this.getMaskTextSelector(),
      ignoreClass: IGNORE_CLASS_NAME,
    };
  }
}
