import { Locator } from "@playwright/test";
import { escapeRegExp } from "Common/Utils/RegExpEscape";

/*
 * An entry of a side menu, by its title, with or without a count.
 *
 * The count drawn beside an entry is said as well as drawn (Badge, #22018):
 * a screen reader hears "Assigned to Me 2", and that is the link's name. So
 * getByRole("link", { name: "Assigned to Me", exact: true }) finds the entry
 * only while it counts nothing, and a loose name finds "Assigned to Me" by
 * "Me" as well. This finds the title, and at most a number after it.
 */

// "2", "1,234", "۱٬۲۳۴": a count as the page's language writes it.
const COUNT_AFTER_THE_TITLE: string = "(?: [\\p{Nd}.,\\u066c\\u202f\\u00a0]+)?";

export type SideMenuEntryFunction = (menu: Locator, title: string) => Locator;

export const sideMenuEntry: SideMenuEntryFunction = (
  menu: Locator,
  title: string,
): Locator => {
  return menu.getByRole("link", {
    name: new RegExp(`^${escapeRegExp(title)}${COUNT_AFTER_THE_TITLE}$`, "u"),
  });
};
