import React from "react";

/*
 * WHETHER A SIDE MENU SHOWS ITS ICONS ONLY: collapsed by its reader, who
 * wants the width for the page (#22018).
 *
 * Told by a context, because a menu's entries reach it in three ways - its
 * `sections`, its `items`, and sections and entries written as its children,
 * some of them drawn by a component of their own (the Recommendations entry,
 * the Enterprise Edition's). All of them end in a SideMenuItem, which asks
 * here how to draw itself. None of them is taken out and put back as the
 * menu collapses and opens, so no count is fetched again for it.
 */
const SideMenuIconsOnlyContext: React.Context<boolean> =
  React.createContext<boolean>(false);

export default SideMenuIconsOnlyContext;
