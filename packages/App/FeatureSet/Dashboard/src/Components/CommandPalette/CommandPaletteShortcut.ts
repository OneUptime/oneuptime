/*
 * The command palette's keyboard shortcut, Cmd/Ctrl + K: shared by the
 * palette (DashboardCommandPalette) and by what stands in for it until it is
 * loaded (LazyDashboardCommandPalette, #12412), so the keys mean the same
 * with the palette there or not.
 *
 * Same guard style as Ask AI's Cmd/Ctrl+I: no other modifier, and no handler
 * has claimed the event (defaultPrevented). No input-focus guard: the
 * chorded shortcut never collides with plain typing.
 */
export function isCommandPaletteShortcut(event: KeyboardEvent): boolean {
  return (
    (event.metaKey || event.ctrlKey) &&
    !event.shiftKey &&
    !event.altKey &&
    event.key.toLowerCase() === "k" &&
    !event.defaultPrevented
  );
}
