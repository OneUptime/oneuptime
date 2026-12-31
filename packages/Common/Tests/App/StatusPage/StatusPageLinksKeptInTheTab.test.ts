import { beforeEach, describe, expect, test } from "@jest/globals";
import {
  StatusPageCustomizationContext,
  canRenderStatusPageCustomHtml,
  releaseCredentialsBeforeCustomCode,
} from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageCustomizations";
import {
  FOLLOW_UP_ACTIVE_WINDOW_FLAG,
  PENDING_HEAD_LINK_STORAGE_KEY,
  STATUS_PAGE_VERIFICATION_TOKEN_STORAGE_KEY,
  readStatusPageVerificationToken,
} from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageRequestLinkStorage";
import {
  StatusPageRequestDeepLink,
  keepStatusPageRequestDeepLink,
  takeStatusPageRequestDeepLink,
} from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageForms";

/*
 * The head script takes a link's parts out of the address and leaves them in
 * the tab (StatusPage/views/index.ejs). A status page with a header or footer
 * of its own lets go of every credential before that HTML can run - and of
 * nothing else, so the page the link is for still finds what it needs.
 */

const STATUS_PAGE_ID: string = "11111111-1111-4111-8111-111111111111";
const FORM_ID: string = "22222222-2222-4222-8222-222222222222";
const REQUEST_ID: string = "33333333-3333-4333-8333-333333333333";
const CREDENTIAL: string = `${REQUEST_ID}-${"ab".repeat(32)}`;

const ALLOWED: StatusPageCustomizationContext = {
  allowStatusPageCustomizations: true,
  isPreview: false,
};

const REQUEST_LINK: StatusPageRequestDeepLink = {
  formId: FORM_ID,
  access: { submissionId: REQUEST_ID },
};

// What the head script leaves of a link in an email.
function leaveHeadLink(link: {
  followUp: string | null;
  request: string | null;
}): void {
  window.sessionStorage.setItem(
    PENDING_HEAD_LINK_STORAGE_KEY,
    JSON.stringify({ formId: FORM_ID, ...link }),
  );
}

beforeEach(() => {
  window.sessionStorage.clear();
  delete (window as unknown as Record<string, unknown>)[
    FOLLOW_UP_ACTIVE_WINDOW_FLAG
  ];
  window.history.replaceState(null, "", "/requests");
});

describe("a link to a request, on a status page with custom HTML", () => {
  test("still opens the request, before and after a sign-in", () => {
    leaveHeadLink({ followUp: null, request: REQUEST_ID });
    releaseCredentialsBeforeCustomCode();

    expect(takeStatusPageRequestDeepLink(STATUS_PAGE_ID)).toEqual(REQUEST_LINK);

    // Kept by the Requests page for the way back from the sign-in page.
    releaseCredentialsBeforeCustomCode();

    expect(takeStatusPageRequestDeepLink(STATUS_PAGE_ID)).toEqual(REQUEST_LINK);
  });

  test("with a follow-up credential leaves nothing for custom code", () => {
    leaveHeadLink({ followUp: CREDENTIAL, request: null });
    keepStatusPageRequestDeepLink(STATUS_PAGE_ID, {
      formId: FORM_ID,
      access: { credential: CREDENTIAL },
    });
    releaseCredentialsBeforeCustomCode();

    expect(window.sessionStorage).toHaveLength(0);
  });

  test("that cannot be read is dropped", () => {
    window.sessionStorage.setItem(PENDING_HEAD_LINK_STORAGE_KEY, "{");
    releaseCredentialsBeforeCustomCode();

    expect(window.sessionStorage).toHaveLength(0);
  });
});

describe("the page's own header and footer, after a follow-up link", () => {
  function showsCustomHtmlAt(pathname: string): boolean {
    window.history.replaceState(null, "", pathname);

    return canRenderStatusPageCustomHtml({ context: ALLOWED, pathname });
  }

  test("are hidden on the Requests page and back on the next one", () => {
    (window as unknown as Record<string, unknown>)[
      FOLLOW_UP_ACTIVE_WINDOW_FLAG
    ] = true;

    expect(showsCustomHtmlAt("/requests")).toBe(false);
    expect(showsCustomHtmlAt("/requests/")).toBe(false);
    expect(showsCustomHtmlAt("/incidents")).toBe(true);
  });

  test("stay hidden everywhere while the tab still keeps the credential", () => {
    keepStatusPageRequestDeepLink(STATUS_PAGE_ID, {
      formId: FORM_ID,
      access: { credential: CREDENTIAL },
    });

    expect(showsCustomHtmlAt("/incidents")).toBe(false);
  });
});

describe("the code of a link that confirms a subscription", () => {
  test("is there again after a reload, until custom code runs", () => {
    window.sessionStorage.setItem(
      STATUS_PAGE_VERIFICATION_TOKEN_STORAGE_KEY,
      "a-code",
    );

    expect(readStatusPageVerificationToken()).toBe("a-code");
    expect(readStatusPageVerificationToken()).toBe("a-code");

    releaseCredentialsBeforeCustomCode();

    expect(readStatusPageVerificationToken()).toBeNull();
  });

  test("is kept, and leaves the address, where the head script did not take it", () => {
    window.history.replaceState(
      null,
      "",
      "/confirm-subscription/1?verification-token=a-code&lang=de",
    );

    expect(readStatusPageVerificationToken()).toBe("a-code");
    expect(window.location.search).toBe("?lang=de");
    expect(readStatusPageVerificationToken()).toBe("a-code");
  });
});
