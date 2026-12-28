import {
  getBootstrappedStatusPage,
  getBootstrappedStatusPageId,
  getStatusPageBootstrap,
  getStatusPageBootstrapScriptJson,
  normalizeStatusPageHost,
  STATUS_PAGE_BOOTSTRAP_GLOBAL,
  STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE,
  StatusPageBootstrap,
} from "../../../Types/StatusPage/StatusPageBootstrap";
import { describe, expect, test } from "@jest/globals";

/*
 * The page a status page's HTML was rendered for (#12396): what the server
 * writes, and when the app takes it rather than asking the API which page
 * its address is - and, with it, whether anyone may read the page, when
 * the app asks for its overview alongside its settings.
 */

const PAGE_ID: string = "5c000000-0000-4000-8000-000000000001";
const DOMAIN: string = "status.acme.example";

describe("the names both ends share", () => {
  test("the window property and the template variable", () => {
    expect(STATUS_PAGE_BOOTSTRAP_GLOBAL).toBe("__ONEUPTIME_STATUS_PAGE__");
    expect(STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE).toBe("statusPageBootstrapJson");
  });
});

describe("normalizeStatusPageHost", () => {
  test.each([
    [DOMAIN, DOMAIN],
    ["Status.ACME.example", DOMAIN],
    [`${DOMAIN}:8443`, DOMAIN],
    [`  ${DOMAIN}  `, DOMAIN],
    ["xn--bcher-kva.example", "xn--bcher-kva.example"],
    ["localhost", "localhost"],
  ])("%s is %s", (host: string, normalized: string) => {
    expect(normalizeStatusPageHost(host)).toBe(normalized);
  });

  test.each([
    [""],
    ["[2001:db8::1]:443"],
    ["status.acme.example/path"],
    ["status acme.example"],
    ['status.acme.example"><script>'],
    ["status..acme.example"],
    [".status.acme.example"],
    [`${"a".repeat(250)}.example`],
  ])("%s is no host name", (host: string) => {
    expect(normalizeStatusPageHost(host)).toBeNull();
  });

  test("anything that is not a string is no host name", () => {
    expect(normalizeStatusPageHost(undefined)).toBeNull();
    expect(normalizeStatusPageHost(null)).toBeNull();
    expect(normalizeStatusPageHost(42)).toBeNull();
    expect(normalizeStatusPageHost({ host: DOMAIN })).toBeNull();
  });
});

describe("getStatusPageBootstrap, on the server", () => {
  test("names the page and the address it was found by", () => {
    expect(
      getStatusPageBootstrap({
        statusPageId: PAGE_ID,
        host: "Status.Acme.Example:443",
      }),
    ).toEqual({ statusPageId: PAGE_ID, host: DOMAIN, isOpenToEveryone: false });
  });

  test("says anyone may read the page only when the lookup said exactly that", () => {
    expect(
      getStatusPageBootstrap({
        statusPageId: PAGE_ID,
        host: DOMAIN,
        isOpenToEveryone: true,
      }),
    ).toEqual({ statusPageId: PAGE_ID, host: DOMAIN, isOpenToEveryone: true });

    for (const isOpenToEveryone of [false, undefined]) {
      expect(
        getStatusPageBootstrap({
          statusPageId: PAGE_ID,
          host: DOMAIN,
          isOpenToEveryone: isOpenToEveryone,
        })?.isOpenToEveryone,
      ).toBe(false);
    }
  });

  test("writes nothing for an id that is not one", () => {
    expect(
      getStatusPageBootstrap({ statusPageId: "not-an-id", host: DOMAIN }),
    ).toBeNull();
    expect(
      getStatusPageBootstrap({ statusPageId: "", host: DOMAIN }),
    ).toBeNull();
  });

  test("writes nothing for an address that is not a host name", () => {
    expect(
      getStatusPageBootstrap({ statusPageId: PAGE_ID, host: "" }),
    ).toBeNull();
    expect(
      getStatusPageBootstrap({
        statusPageId: PAGE_ID,
        host: "status.acme.example</script>",
      }),
    ).toBeNull();
  });
});

describe("getStatusPageBootstrapScriptJson", () => {
  test("is the bootstrap as JSON, and nothing more", () => {
    const bootstrap: StatusPageBootstrap = {
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: true,
    };

    const json: string = getStatusPageBootstrapScriptJson(bootstrap);

    expect(JSON.parse(json)).toEqual(bootstrap);
    expect(json).toBe(
      `{"statusPageId":"${PAGE_ID}","host":"${DOMAIN}","isOpenToEveryone":true}`,
    );
  });

  test("cannot end the <script> it is written into, whatever it is handed", () => {
    const json: string = getStatusPageBootstrapScriptJson({
      statusPageId: PAGE_ID,
      host: "</script><script>alert(1)</script>",
      isOpenToEveryone: false,
    });

    expect(json).not.toMatch(/[<>&]/);
    expect(JSON.parse(json)["host"]).toBe("</script><script>alert(1)</script>");
  });
});

describe("getBootstrappedStatusPageId, in the app", () => {
  const bootstrap: StatusPageBootstrap = {
    statusPageId: PAGE_ID,
    host: DOMAIN,
    isOpenToEveryone: false,
  };

  test("takes the id at the address it was found by", () => {
    expect(
      getBootstrappedStatusPageId({ bootstrap: bootstrap, hostname: DOMAIN }),
    ).toBe(PAGE_ID);
  });

  test("whatever the case the browser writes the address in", () => {
    expect(
      getBootstrappedStatusPageId({
        bootstrap: bootstrap,
        hostname: "STATUS.acme.example",
      }),
    ).toBe(PAGE_ID);
  });

  test("not at another address: a page kept for a request that named another", () => {
    expect(
      getBootstrappedStatusPageId({
        bootstrap: { statusPageId: PAGE_ID, host: "status.other.example" },
        hostname: DOMAIN,
      }),
    ).toBeNull();
    expect(
      getBootstrappedStatusPageId({
        bootstrap: bootstrap,
        hostname: `www.${DOMAIN}`,
      }),
    ).toBeNull();
  });

  test.each([
    ["nothing", undefined],
    ["null", null],
    ["a string", PAGE_ID],
    ["a list", [PAGE_ID, DOMAIN]],
    ["no id", { host: DOMAIN }],
    ["an id that is not one", { statusPageId: "not-an-id", host: DOMAIN }],
    ["an id that is not a string", { statusPageId: 42, host: DOMAIN }],
    ["no address", { statusPageId: PAGE_ID }],
    ["an address that is not one", { statusPageId: PAGE_ID, host: "" }],
  ])("not from %s: the app asks the API", (_label: string, value: unknown) => {
    expect(
      getBootstrappedStatusPageId({ bootstrap: value, hostname: DOMAIN }),
    ).toBeNull();
  });

  test("not at an address that is no host name", () => {
    expect(
      getBootstrappedStatusPageId({
        bootstrap: { statusPageId: PAGE_ID, host: DOMAIN },
        hostname: "",
      }),
    ).toBeNull();
  });

  test("reads what the server wrote", () => {
    const written: StatusPageBootstrap | null = getStatusPageBootstrap({
      statusPageId: PAGE_ID,
      host: `${DOMAIN}:443`,
    });

    expect(
      getBootstrappedStatusPageId({
        bootstrap: JSON.parse(getStatusPageBootstrapScriptJson(written!)),
        hostname: DOMAIN,
      }),
    ).toBe(PAGE_ID);
  });
});

describe("getBootstrappedStatusPage, in the app", () => {
  test("takes the page, and that anyone may read it, at the address it was found by", () => {
    expect(
      getBootstrappedStatusPage({
        bootstrap: {
          statusPageId: PAGE_ID,
          host: DOMAIN,
          isOpenToEveryone: true,
        },
        hostname: DOMAIN,
      }),
    ).toEqual({ statusPageId: PAGE_ID, isOpenToEveryone: true });
  });

  test.each([
    ["false", false],
    ["the string true", "true"],
    ["1", 1],
    ["nothing", undefined],
  ])(
    "open to everyone only when the HTML says true, not %s",
    (_label: string, isOpenToEveryone: unknown) => {
      expect(
        getBootstrappedStatusPage({
          bootstrap: {
            statusPageId: PAGE_ID,
            host: DOMAIN,
            isOpenToEveryone: isOpenToEveryone,
          },
          hostname: DOMAIN,
        }),
      ).toEqual({ statusPageId: PAGE_ID, isOpenToEveryone: false });
    },
  );

  test("nothing at another address, whatever it says of the page", () => {
    expect(
      getBootstrappedStatusPage({
        bootstrap: {
          statusPageId: PAGE_ID,
          host: "status.other.example",
          isOpenToEveryone: true,
        },
        hostname: DOMAIN,
      }),
    ).toBeNull();
  });

  test("reads what the server wrote", () => {
    const written: StatusPageBootstrap | null = getStatusPageBootstrap({
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: true,
    });

    expect(
      getBootstrappedStatusPage({
        bootstrap: JSON.parse(getStatusPageBootstrapScriptJson(written!)),
        hostname: DOMAIN,
      }),
    ).toEqual({ statusPageId: PAGE_ID, isOpenToEveryone: true });
  });
});
