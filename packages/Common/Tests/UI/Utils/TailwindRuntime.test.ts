import { afterEach, describe, expect, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  hasClassAttribute,
  loadTailwindRuntime,
  loadTailwindRuntimeFor,
} from "../../../UI/Utils/TailwindRuntime";

/*
 * The page's stylesheet partial (Common/Server/Views/Partials/
 * TailwindStylesheet.ejs) gives the page this function; a page that loads
 * the runtime from the start has none.
 */
interface RuntimeLoaderWindow {
  oneUptimeLoadTailwindRuntime?: unknown;
}

const runtimeWindow: RuntimeLoaderWindow =
  window as unknown as RuntimeLoaderWindow;

afterEach(() => {
  delete runtimeWindow.oneUptimeLoadTailwindRuntime;
});

describe("hasClassAttribute", () => {
  test.each([
    ['<div class="mt-4">Hi</div>', true],
    ["<div class='mt-4'>Hi</div>", true],
    ["<DIV CLASS=mt-4>Hi</DIV>", true],
    ['<a href="/" class = "px-2">Home</a>', true],
    ['<img\nclass="h-8"\nsrc="/logo.png">', true],
    ['<div data-class="x">Hi</div>', false],
    ['<div className="mt-4">Hi</div>', false],
    ["<p>Write class=mt-4 in your HTML.</p>", false],
    ["<p>Plain words.</p>", false],
    ["", false],
    [null, false],
    [undefined, false],
  ])("%j: %s", (html: string | null | undefined, expected: boolean) => {
    expect(hasClassAttribute(html)).toBe(expected);
  });
});

describe("loadTailwindRuntime", () => {
  test("asks the page's loader for the runtime", () => {
    const load: MockFunction = getJestMockFunction();
    runtimeWindow.oneUptimeLoadTailwindRuntime = load;

    loadTailwindRuntime();

    expect(load).toHaveBeenCalledTimes(1);
  });

  test("does nothing on a page that has no loader, or something else by its name", () => {
    expect(() => {
      loadTailwindRuntime();
    }).not.toThrow();

    runtimeWindow.oneUptimeLoadTailwindRuntime = "not a function";

    expect(() => {
      loadTailwindRuntime();
    }).not.toThrow();
  });
});

describe("loadTailwindRuntimeFor", () => {
  test("loads it when any of the markup carries a class", () => {
    const load: MockFunction = getJestMockFunction();
    runtimeWindow.oneUptimeLoadTailwindRuntime = load;

    loadTailwindRuntimeFor([null, "<p>Hi</p>", '<nav class="flex">x</nav>']);

    expect(load).toHaveBeenCalledTimes(1);
  });

  test("leaves it when none does", () => {
    const load: MockFunction = getJestMockFunction();
    runtimeWindow.oneUptimeLoadTailwindRuntime = load;

    loadTailwindRuntimeFor([]);
    loadTailwindRuntimeFor([null, undefined, ""]);
    loadTailwindRuntimeFor(["<p>Hi</p>", '<a href="/">Home</a>']);

    expect(load).not.toHaveBeenCalled();
  });
});
