# Mobile design system

The on-call app is used in a hurry, often at night, on a phone held in one
hand. Every screen follows the same few rules so that it reads as one product.

## Principles

- **Status first.** State and severity lead every row and detail page. The
  word always carries the meaning; colour and dots only repeat it.
- **One primary action per view.** Filled indigo marks it. Everything else is
  secondary (outlined), tonal (soft indigo) or ghost (text).
- **Cards on a canvas.** Grouped content sits on rounded `Card` / `ListGroup`
  surfaces over the grey `backgroundPrimary` canvas. Avoid bare full-bleed
  white strips and nested cards.
- **Comfortable targets.** Controls are at least 44–48 points tall; response
  actions are 50 (`RESPONSE_ACTION_HEIGHT`). A control may draw smaller than
  its target - a 34-point filter chip in a 48-point row - but never answer to
  less.
- **Light and dark.** The app follows the device appearance, and people can
  override it under Settings → Appearance. Never hard-code a colour: read it
  from `useTheme().theme.colors`.

## Visual language

The app should feel like a calm, native tool, not a dashboard on alert.

- **Flat surfaces.** No gradients, glows or sheens: buttons are solid fills,
  cards are a surface, a hairline and the faint `card` shadow.
- **Colour means status.** One accent (indigo) marks actions, links and
  selection. Red, orange, amber and green appear only where they say how
  something stands - a severity, a state dot, a count of problems - never to
  decorate an icon, a heading or a tool. A row's icon is the list's grey
  unless its own count needs a look.
- **Say it once.** A severity is its badge; it is not repeated in a coloured
  rail down the card, a tinted border and a coloured icon as well.
- **Selection is a soft accent.** Selected chips, tiles and filters take the
  `cardAccent` fill, an accent border and an accent label; a single choice
  needs no check mark. Segmented controls raise the selected half as a card;
  their labels are 13pt like the system's, and a count follows its label in
  the tertiary colour (`count` on a segment) rather than in brackets.
- **Quiet type.** Weights stop at 700 (large titles and big figures); labels
  are 500-600. Headings are words: no icon beside every section title.
  Eyebrows, group titles and status labels ("On call") are sentence case,
  never shouted capitals: the `overline` style is a semibold 13pt label and
  does not change the case of its text.

## Styling rules

- Use inline styles or `StyleSheet` with theme tokens. The app does **not**
  use NativeWind or `className`. NativeWind's JSX runtime silently dropped
  `Pressable` style callbacks on iOS and Android, which left most cards
  unstyled on devices; `src/__tests__/nativeStyling.test.ts` keeps it out.
- Spacing, radii, type and shadows come from `src/theme/tokens.ts`:
  - `spacing`: `xxs 2`, `xs 4`, `sm 8`, `md 12`, `lg 16`, `xl 20`, `xxl 24`,
    `xxxl 32`. Screen gutters are `spacing.xl` (20).
  - `radius`: `sm 8`, `md 12` (buttons, inputs), `lg 16` (cards), `xl 22`
    (sheets), `pill`.
  - `typography`: `largeTitle`, `title`, `title2`, `title3`, `headline`,
    `body`, `callout`, `subhead`, `footnote`, `overline`, `caption`. Spread a
    variant into a text style (`...typography.subhead`) or use `AppText`.
  - `elevation(level, theme.dark)`: `card`, `raised`, `overlay` shadows.
- Tint a colour with `withAlpha(color, 0.12)` from `src/utils/color.ts`,
  never by appending hex digits to a string.
- Filled controls use `textInverse` for their label. In dark mode that token
  is dark, because dark-mode fills are light.

## Colour tokens

| Purpose            | Tokens                                                                                                                                                |
| ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| Canvas / surfaces  | `backgroundPrimary` (canvas), `backgroundElevated` (cards), `backgroundSecondary` (sheets, tab bar), `backgroundTertiary` (muted fills, pressed rows) |
| Text               | `textPrimary`, `textSecondary`, `textTertiary`, `textInverse`                                                                                         |
| Borders            | `borderDefault` (inputs, outlined buttons), `borderSubtle` (cards, separators)                                                                        |
| Actions            | `actionPrimary`, `actionPrimaryPressed`, `actionDestructive`, `cardAccent` (soft accent fill)                                                         |
| Status text / tint | `statusError`/`statusErrorBg`, `statusWarning`/`statusWarningBg`, `statusSuccess`/`statusSuccessBg`, `statusInfo`/`statusInfoBg`                      |
| Domain             | `severity*`, `state*`, `oncallActive*`, `oncallInactive*`                                                                                             |
| Scrim              | `overlay`                                                                                                                                             |

Every foreground/background pairing above is checked for 4.5:1 contrast in
both palettes by `src/theme/colors.test.ts`.

## Components

| Component                                                                       | Use it for                                                                                                                                  |
| ------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `AppText`                                                                       | Any text: `variant` from the type scale, `tone` for colour.                                                                                 |
| `Card`                                                                          | A rounded surface; pass `onPress` for a tappable card. Variants: `elevated`, `outlined`, `tinted`.                                          |
| `ListGroup` + `ListItem`                                                        | Settings-style grouped rows with icon, title, subtitle, value and chevron or trailing control.                                              |
| `IconBadge`                                                                     | An icon on a soft tinted tile, for the one icon that speaks for a card (guidance, an empty state); list rows use a bare icon.               |
| `StatusPill`                                                                    | A compact status label with an optional coloured dot. Tones: `neutral`, `danger`, `warning`, `success`, `info`, `accent`.                   |
| `Banner`                                                                        | Inline info, warning, error or success messages, optionally tappable or with an action.                                                     |
| `GradientButton`                                                                | Buttons, drawn as flat fills (the name is historical). Variants: `primary`, `secondary`, `tonal`, `destructive`, `ghost`; sizes `md`, `sm`. |
| `ScreenIntro`                                                                   | A screen's large title and one-line description.                                                                                            |
| `SectionHeader`                                                                 | A section title with an optional count and action link.                                                                                     |
| `ListSectionHeader`                                                             | A list's Active / Resolved heading and count; `action` for one thing to do with every row (Acknowledge All).                                |
| `PostmortemSection`                                                             | An incident's postmortem, read-only: its status, a preview of the write-up and its action items.                                            |
| `EmptyState`                                                                    | Empty, error and success placeholders with an optional action.                                                                              |
| `SearchField`, `ListFilters`, `SegmentedControl`                                | List search, filter chips and view switching.                                                                                               |
| `SearchFilterRow`, `FilterButton`                                               | A list's search with its Filter button beside it; the button is tinted and counts the filters that are on.                                  |
| `FilterSheet`, `FilterChip`                                                     | A list's filters, one section per facet, values as toggle chips; nothing applies until Show results.                                        |
| `ActiveFilterBar`                                                               | The filters that are on, under the search: each opens the sheet or comes off with its own cross.                                            |
| `RecordOwnersAndLabels`                                                         | A record's owners (You first) and labels, as rows of its Details section.                                                                   |
| `ResponseRow`                                                                   | Incident, alert, episode, monitor and security case list cards; `badge` for a word that needs a decision.                                   |
| `RowQuickAction`                                                                | The neutral Acknowledge / Resolve button at the foot of a list row.                                                                         |
| `ResponseDetailHeader`, `ResponseActions`, `ResponseSection`, `ResponseInfoRow` | Detail page structure.                                                                                                                      |
| `QueryErrorNotice`                                                              | A failed background read with a retry.                                                                                                      |
| `EmptyDetailPane`                                                               | The detail pane beside a list before anything is opened in it: "No incident selected" and how to fill it.                                   |
| `CaseSheet`, `CaseSheetOption`                                                  | A security case's decision sheets (status, priority, close, approval): the question, radio choices, the buttons last.                       |

## Layout

- Scrollable pages use `useScreenPadding()` for bottom clearance above the
  floating tab bar, and `padding: spacing.xl` followed by
  `...useContentGutters()` for gutters (see below).
- Headers are provided by `useStackScreenOptions()`: the project switcher on
  the canvas colour with no hairline.
- Keep failed and SSO-locked reads distinct from empty success, and keep
  confirmations on destructive actions.

## Windows, panes and foldables

The app lays itself out by the size of the window it is drawn in, never by
the kind of device. A foldable is a phone and a tablet in one hand and turns
from one into the other mid-task; Split View, Slide Over, iPhone Mirroring and
Android desktop windows make any size possible anywhere. The rules live in
`src/layout/windowLayout.ts` (pure, unit-tested) and are read through
`useWindowLayout()`, `usePane()` and `useContentGutters()` in
`src/layout/WindowLayoutProvider.tsx`. Never branch on `Platform.isPad`, a device
model, a list of known screen sizes or the orientation.

The rows are checked in order; the first that fits the window wins.

| Window                                                                                                                                                  | Navigation           | Panes                        |
| ------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------- | ---------------------------- |
| 840 points or wider, with room for two 360-point panes beside the rail (an unfolded Fold either way up, the iPhone Duo held open, a tablet on its side) | Rail down the left   | List and detail side by side |
| 600 points or wider and wider than tall (a phone on its side)                                                                                           | Rail down the left   | One                          |
| Anything else (phones and smaller tablets held upright, cover screens, narrow splits)                                                                   | Bar along the bottom | One                          |

- **Two panes.** The Inbox, Monitors and On-Call stacks use
  `createAdaptiveStackNavigator` (`src/navigation`): one navigation state,
  drawn as the native stack on a narrow window and as a list pane beside a
  detail pane on a wide one. The divider sits on the window's centre line when
  the list fits there (320 to 440 points) - the fold of a book-style foldable,
  so nothing crosses the crease when it is half open - and otherwise the list
  takes 38% of the space, between 360 and 420 points. Settings stays one
  column: it is a page of switches, not a list of records.
- **Opening from the list replaces the detail.** A row tapped beside an open
  record opens in the pane; it does not stack. Screens opened from inside the
  pane still push. Sheets (`overlayRouteNames`) open over the pane.
- **Before anything is opened** the pane shows `emptyDetail`. Beside a list of
  records that is an `EmptyDetailPane` whose title describes the pane ("No
  incident selected") rather than giving an order, so it stays true beside an
  empty list. Beside a list that is really a menu, show the destination people
  want most instead, and name its route in `emptyDetailRouteName` so the list
  marks its row: On-Call shows the team's roster.
- **Rows beside a detail** read `useListPane()`: pass `selected` (the open
  record, drawn with an accent border on `cardAccent`, like the project
  sheet's current project) and drop the forward chevron (`showChevron`).
- **Readable width.** Content stops at 720 points (`READABLE_CONTENT_WIDTH`)
  and the gutters grow; Home splits into two columns from 960 points.
  Bottom sheets stop at 640 points (`SHEET_MAX_WIDTH`) and are centred.
- **Safe areas are per edge.** A pane is handed only the insets of the window
  edges it touches, and the rail covers the left inset. Use the gutters hook
  rather than adding `insets.left` yourself; foldable cameras sit off-centre.
- **Nothing is lost when the window changes.** Screens opened from a list
  never move between layouts, so their own state survives a fold. A list is
  drawn afresh in its new pane, so keep its view state (search, filter,
  segment) in `usePaneState()` and restore its scroll with
  `usePaneScrollRestoration()`. Do not apply route params again on remount
  (see the `appliedParams` pattern in `IncidentsScreen`).
- **Short windows.** Under 480 points tall (a phone on its side) the header
  bar is 32 points on iOS, so the project switcher slims to fit it: the
  project's name on a 24-point avatar, without the "Project" caption, with a
  44-point touch area. Pages give a large title's height to their content
  there (see `InboxScreen`).
- **Headers drawn in JavaScript** (Home's, the list pane's) take
  `useHeaderHeightOverride()`. React Navigation sizes any iPhone window wider
  than tall as a phone on its side; the iPhone Duo held open is wider than
  tall but of a regular height, and gets the regular 44-point bar.
- **Labels in buttons keep their width.** Yoga shrinks a text that may shrink,
  and iOS and Android then break a one-word label across lines; browsers
  never do, so the web suite cannot catch it. Stack the buttons instead (see
  `RESPONSE_ACTION_MIN_WIDTH`). A label of two words, which every platform
  breaks at the space, asks for a wider minimum of its own
  (`ResponseAction.minWidth`): paged again, "Acknowledge again" takes
  `PAGE_AGAIN_ACTION_MIN_WIDTH`, so it fills the card's first row on a phone
  and Resolve and Escalate share the row under it.

### Hinge and posture

Where the platform reports how the window folds - the Android module
`modules/window-posture`, or a browser's viewport segments - the posture
(`src/layout/windowPosture.ts`) refines the rules above. Where nothing
reports one, the posture is `unknown` and the layout is exactly the table
above: never assume a fold the platform did not report.

| Posture                                                                                             | Two-pane stacks                                                                              | Navigation           |
| --------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- | -------------------- |
| Half open on a table (a fold running side to side splits the window, each half at least 280 points) | Stacked: the detail above the fold, the list below it, a 24-point band clear around the fold | Bar along the bottom |
| Half open like a book (a fold running top to bottom splits the window)                              | Side by side, meeting on the fold wherever it is; the divider is fixed                       | As the table above   |
| Flat, or no fold                                                                                    | Side by side; the divider has a handle the reader can drag                                   | As the table above   |
| Unknown                                                                                             | As the table above; no handle                                                                | As the table above   |

- **The line between stacked panes runs on the fold**, along the middle of
  the band (`pane-fold-line`), as the divider runs along a book's fold: the
  crease and the line are one, with the same room above and below it.
- **Panes know their edges.** A stacked pane says so (`usePane().arrangement`
  is `"stacked"`), carries its own `height`, and hands its contents only the
  window insets it touches: the detail above the fold has no bottom inset and
  no tab bar to clear (`useScreenPadding()` reads `reachesBottom`), the list
  below it has no top inset. Decide "short" from the pane's height
  (`getHeightClass(usePane().height)`), not the window's: below a tabletop fold
  the Inbox gives its title's height to the list on a tall window.
- **Below a tabletop fold a list opens at its first row**, its header (view
  switch, search, filters) a short scroll up. Wrap the list's header in a view
  with `onLayout={scroll.onHeaderLayout}` and pass the list's top padding as
  `headerTop` to `usePaneScrollRestoration()`; the list stays at its first row
  while the header settles, until the reader scrolls it. Draw what stands in
  for the rows - the skeleton while they load, the error with Retry - through
  `ListStatusScroll` (`src/components`), which opens past the header the same
  way, so the reader sees it at once.
- **The divider's handle** (`src/navigation/PaneDivider.tsx`) sits in the
  middle of the divider, so it never takes a swipe meant for a card. Dragging
  moves only the pane around the list; the layout takes the new width when the
  reader lets go (`useListPaneWidthControl()`), and it is remembered
  (`src/storage/listPaneWidth.ts`). Let go within 16 points of the layout's own
  position, the divider settles on it; a double tap, or a screen reader's,
  puts it back. From a keyboard it is a tab stop with a ring while it has
  focus: the arrow keys move it 40 points (`DIVIDER_STEP`, a screen reader's
  step), Home and End take it to either end, Enter puts it back
  (`getDividerKeyMove()` in `src/layout/paneDivider.ts`).
- **A one-pane screen splits on a tabletop fold too**, when it has a natural
  split: what the reader reads without touching above the fold, the rows they
  tap below it, each half scrolling and refreshing on its own. Home puts Needs
  attention and On-Call above, Service health and Grouped events below;
  Settings puts the account and workspace above, everything else below. Use
  `useFoldSplit()` and `FoldSplitView` (`src/layout/FoldSplitView.tsx`); it
  gives no split - keep the screen's one scroll - when less than 160 points
  are left above the fold under the screen's header
  (`MIN_ABOVE_FOLD_HEIGHT`). A screen that is one long read (a record, a
  form) does not split.
- **A sheet rises over the half on the table**, never over the fold: on a
  tabletop fold its height stops at the lower half's, and while the keyboard
  is up it moves above the fold, the keys below it, as on a laptop. Place
  every sheet with `useSheetPlacement()` (`src/layout/useSheetPlacement.ts`):
  its backdrop's justify, its `maxHeight`, its corners, and whether
  `KeyboardAvoidingView` is on. Off a tabletop fold it places the sheet as
  before.
