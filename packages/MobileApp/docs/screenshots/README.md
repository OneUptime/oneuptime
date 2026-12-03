# Mobile experience v2 screenshots

These are screenshots of the actual Expo / React Native Web application using
synthetic projects, accounts and incident data. They are not native iOS or
Android device captures. Authentication codes and calendar URLs are deliberately
non-production fixtures.

The browser journeys cover every screen that can run on web, plus search,
recovery, project switching and bottom-scroll states. Biometric lock is covered
by native-platform component tests, not a fabricated browser capability.

This second redesign introduces the paper-and-ink theme, five-tab navigation,
a unified Inbox, compact response layouts and simpler authentication. These
captures replace the earlier navy design and wait for navigation to settle.

The December 2026 refresh keeps those layouts and draws them flat: neutral
surfaces, colour only for status, one indigo accent and quieter type, as
[the design system's visual language](../DESIGN_SYSTEM.md#visual-language)
sets out. Every image here was captured again in it.

A second pass stops small labels shouting in capitals, gives segmented
controls quieter counts, puts an incident's postmortem on its page and lets
the Inbox acknowledge every waiting incident or alert at once.

| Postmortem on the incident page                    | Acknowledge All in the Inbox                              |
| -------------------------------------------------- | --------------------------------------------------------- |
| ![Postmortem](iphone-size-incident-postmortem.png) | ![Acknowledge All](iphone-size-inbox-acknowledge-all.png) |

| Project-focused overview      | Remembered project switcher                         | Incident inbox                          |
| ----------------------------- | --------------------------------------------------- | --------------------------------------- |
| ![Home](iphone-size-home.png) | ![Switch project](iphone-size-project-switcher.png) | ![Incidents](iphone-size-incidents.png) |

| Incident response                                   | On-call hub                                 | Coverage review                                     |
| --------------------------------------------------- | ------------------------------------------- | --------------------------------------------------- |
| ![Incident detail](iphone-size-incident-detail.png) | ![On-call](iphone-size-oncall-overview.png) | ![Coverage](iphone-size-oncall-coverage-review.png) |

| Sign in                         | Settings                              | Bottom clearance                                                |
| ------------------------------- | ------------------------------------- | --------------------------------------------------------------- |
| ![Login](iphone-size-login.png) | ![Settings](iphone-size-settings.png) | ![Settings scrolled to bottom](iphone-size-settings-bottom.png) |

All phone and tablet images use one of four viewport prefixes:

- `small-phone`: 320 × 740
- `iphone-size`: 390 × 844
- `android-size`: 412 × 915
- `tablet`: 768 × 1024

Each also has a dark set of the main screens (`-dark`: home, incidents,
incident detail, on-call and settings).

| Dark: Home                         | Dark: incident                                    | Dark: on-call                            |
| ---------------------------------- | ------------------------------------------------- | ---------------------------------------- |
| ![Home](iphone-size-home-dark.png) | ![Incident](iphone-size-incident-detail-dark.png) | ![On-call](iphone-size-on-call-dark.png) |

## A tablet on its side

The `tablet-landscape-` images come from `tests/ui/tablets.spec.js`, on a
1280 × 800 window: the destinations on a rail, each list beside what is opened
from it, Home in two columns and the sheets at their readable width. A light
set, and a dark one (`-dark`).

| Home in two columns                | The Inbox beside an incident               | On-Call beside the team's roster         |
| ---------------------------------- | ------------------------------------------ | ---------------------------------------- |
| ![Home](tablet-landscape-home.png) | ![Incident](tablet-landscape-incident.png) | ![On-call](tablet-landscape-on-call.png) |

| A monitor beside the list                | A security case beside the list                      | Dark: an incident beside the Inbox                   |
| ---------------------------------------- | ---------------------------------------------------- | ---------------------------------------------------- |
| ![Monitor](tablet-landscape-monitor.png) | ![Security case](tablet-landscape-security-case.png) | ![Dark incident](tablet-landscape-incident-dark.png) |

## Foldables and wide windows

The `foldables-` images come from `tests/ui/foldables.spec.js`, which sets its
own windows and folds them mid-task: the Galaxy Z Fold's cover screen
(344 × 882) and inner screen (884 × 1104, or 1104 × 884 on its side), the
iPhone Duo held open (951 × 669) and a phone on its side (852 × 393).

| Cover screen                                           | Unfolded: list beside its detail                       | iPhone Duo held open                            |
| ------------------------------------------------------ | ------------------------------------------------------ | ----------------------------------------------- |
| ![Cover screen incident](foldables-cover-incident.png) | ![Inner screen incident](foldables-inner-incident.png) | ![iPhone Duo on-call](foldables-duo-oncall.png) |

| Folded mid-note                                            | Unfolded again, nothing lost                               | On its side: Home in two columns                           |
| ---------------------------------------------------------- | ---------------------------------------------------------- | ---------------------------------------------------------- |
| ![Note on the cover screen](foldables-fold-note-cover.png) | ![Note on the inner screen](foldables-fold-note-inner.png) | ![Home in two columns](foldables-inner-landscape-home.png) |

| Dark: cover screen                                      | Dark: unfolded                                          | A phone on its side                                       |
| ------------------------------------------------------- | ------------------------------------------------------- | --------------------------------------------------------- |
| ![Dark cover screen](foldables-cover-incident-dark.png) | ![Dark inner screen](foldables-inner-incident-dark.png) | ![Phone on its side](foldables-phone-landscape-inbox.png) |

## Hinge and posture

The posture images come from `tests/ui/posture-foldables.spec.js`, where
Chromium's DevTools half close the phone - on a table and like a book - and
open it flat. On Android the app learns this from its posture module; the
iPhone Duo keeps the layout above until iOS has one. Below a tabletop fold a
list opens at its first row, and one that could not load shows why at once
(`foldables-tabletop-list-error.png`).

| Half open on a table                                  | A Galaxy Z Flip on a table                               | Half open like a book                        |
| ----------------------------------------------------- | -------------------------------------------------------- | -------------------------------------------- |
| ![Tabletop incident](foldables-tabletop-incident.png) | ![Flip on a table](foldables-tabletop-flip-incident.png) | ![Book posture](foldables-book-incident.png) |

| Flat: the divider's handle                    | The divider dragged                                | Dark: on a table                                       |
| --------------------------------------------- | -------------------------------------------------- | ------------------------------------------------------ |
| ![Divider handle](foldables-flat-divider.png) | ![Divider moved](foldables-flat-divider-moved.png) | ![Dark tabletop](foldables-tabletop-incident-dark.png) |

Home and Settings split on a tabletop fold too: what needs the reader above
it, the rows to tap below it, each half scrolling on its own. Sheets rise
over the half on the table and stop at the band around the fold. From a
keyboard, the divider's handle shows a ring while the arrow keys move it.

| Home on a table                               | Settings on a table                                   | A sheet on a table                                          |
| --------------------------------------------- | ----------------------------------------------------- | ----------------------------------------------------------- |
| ![Tabletop Home](foldables-tabletop-home.png) | ![Tabletop Settings](foldables-tabletop-settings.png) | ![Note sheet on a table](foldables-tabletop-note-sheet.png) |

| Home on a Flip                                 | Dark: Home on a table                                   | The divider from a keyboard                                     |
| ---------------------------------------------- | ------------------------------------------------------- | --------------------------------------------------------------- |
| ![Flip Home](foldables-tabletop-flip-home.png) | ![Dark tabletop Home](foldables-tabletop-home-dark.png) | ![Divider from a keyboard](foldables-flat-divider-keyboard.png) |

## Paged again

The `-paged-again` images come from `tests/ui/paged-again.spec.js`: an
acknowledged incident or alert still not resolved when its on-call policy's
acknowledgement timeout ran out, so the policy pages the reader again.
Acknowledge again comes first, filled across the card on a phone so the two
words never break across lines, with Resolve and Escalate side by side under
it - a row each on the smallest phones, and all three in one row on a
tablet. Every viewport has an incident and an alert; the iPhone size also a
dark one.

| Paged again about an incident                                 | Paged again about an alert                              | Dark: paged again                                                       |
| ------------------------------------------------------------- | ------------------------------------------------------- | ----------------------------------------------------------------------- |
| ![Incident paged again](iphone-size-incident-paged-again.png) | ![Alert paged again](iphone-size-alert-paged-again.png) | ![Dark incident paged again](iphone-size-incident-paged-again-dark.png) |

Regenerate every set from a fresh export with
`UPDATE_SCREENSHOTS=1 npm run test-ui`, or one of them with
`-- --project=foldables`, `-- --project=tablets` or `-- --project=iphone-size`.
Put back images that changed only by anti-aliasing.

See [the visual testing guide](../UI_REDESIGN.md) for reproducible capture
commands, coverage and native-device validation limitations. CI attaches each
journey's screenshots to its Playwright report.
