import {
  isWindowBelowWidth,
  PHONE_BELOW_WIDTH_IN_PX,
} from "Common/UI/Utils/UseIsBelowWidth";

/*
 * The tables, the bar along the top and the side menu read the window's
 * width as they are first drawn. Common's jest always has a window; this one
 * runs in node, as whatever a server draws does.
 */
describe("the window's width, where there is no window", () => {
  test("is not read: a page is drawn as for a wide one", () => {
    expect(typeof window).toBe("undefined");
    expect(isWindowBelowWidth(PHONE_BELOW_WIDTH_IN_PX)).toBe(false);
  });
});
