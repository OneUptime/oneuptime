# Publishing OneUptime mobile apps

This is the release runbook for maintainers and AI agents updating the existing
**OneUptime On-Call** apps on Google Play and the Apple App Store. Follow the
repository's [AGENTS.md](../../AGENTS.md) as well. Use Chrome for the store consoles.

The workflow below was used to submit version **1.1.0** on **8 September 2026**.
The user reported it live on 9 September. Recheck the actual store state for every
release; the historical build numbers and links below are context, not instructions
to resubmit that release.

## Release sequence

1. Confirm the source revision, existing store versions, build numbers, and access.
2. Prepare a reviewed mobile-only source snapshot and assign unused versions.
3. Compile, run relevant tests, export both platforms, and build with EAS.
4. Upload the Android AAB to a production draft in Play Console.
5. Upload the iOS build with EAS Submit, then attach it in App Store Connect.
6. Complete metadata/privacy checks and submit each store's review request.
7. Verify review submission and release settings. After approval, verify the new
   version is publicly available.

**A finished EAS build, an uploaded binary, and a saved store draft are separate
milestones. None of them alone means the app is published.**

## Accounts and app identifiers

These identify the existing official apps. Do not create replacement app records,
change package identifiers, or generate fresh signing keys during a routine update.

| Item                                          | Value                                  |
| --------------------------------------------- | -------------------------------------- |
| Expo owner                                    | `oneuptime`                            |
| Expo project slug                             | `oneuptime-on-call`                    |
| Expo project ID                               | `d9f87edc-1c3e-466f-b032-1ced7621aa8a` |
| Android package / iOS bundle identifier       | `com.oneuptime.oncall`                 |
| Apple organization                            | `HackerBay, Inc.`                      |
| Apple team ID                                 | `8TX4M8BXZ4`                           |
| App Store Connect numeric app ID (`ascAppId`) | `6759615391`                           |
| Google Play developer ID                      | `5923739376714705080`                  |
| Google Play console app ID                    | `4975935958575757034`                  |
| Google Play production track ID               | `4697777621038446963`                  |

Useful entry points:

- [Expo project](https://expo.dev/accounts/oneuptime/projects/oneuptime-on-call)
- [Play Console dashboard](https://play.google.com/console/u/4/developers/5923739376714705080/app/4975935958575757034/app-dashboard)
- [Play publishing overview](https://play.google.com/console/u/4/developers/5923739376714705080/app/4975935958575757034/publishing)
- [App Store Connect](https://appstoreconnect.apple.com/apps/6759615391/distribution)
- [Apple Developer account](https://developer.apple.com/account)

Google's `/u/4/` selects a signed-in browser account; that index can change. If a
link opens the wrong account, switch to the account with this developer/app ID.
For 1.6.0 (October 2026) the developer account, **HackerBay Inc**, was under the
HackerBay Google account at `/u/3/`, while `/u/4/` belonged to an unrelated
account that showed a terms-of-service page. A terms page or a "Choose developer
account" list without HackerBay Inc means the wrong account, not a blocker.
Find future drafts through the console; the `/releases/3/` path from 1.1.0 must not
be reused for a different release.

## 1. Establish the release state

Read `app.json`, `app.config.js`, `eas.json`, `package.json`, the lockfile, and the
mobile diff since the last published revision. Inspect the working tree before
changing anything. Other tasks may have uncommitted work in the same repository;
preserve it and choose the release revision deliberately. Include any authorized,
uncommitted mobile changes explicitly and record them.

Run EAS commands from **packages/MobileApp**, where its `package.json` and `eas.json` live.
Running them at the repository root can initialize the wrong Expo project. This
matches [Expo's monorepo instructions](https://docs.expo.dev/build-reference/build-with-monorepos/).

```bash
cd packages/MobileApp
eas --version
eas whoami
eas project:info
eas build:list --platform all --limit 10 --non-interactive
```

Use the installed authenticated EAS CLI, or the official `eas-cli` npm package if
it is unavailable. The September release used the existing Expo login and remote
Android/iOS signing credentials. iOS submission also reused an EAS-stored App
Store Connect API key. Confirm access without printing tokens, private keys,
passwords, service-account JSON, or signed log URLs into the task or guide.

In Chrome, inspect:

- Play **Production**, **Latest releases and bundles**, other testing tracks,
  **Publishing overview**, and **App content**. A test upload may already occupy
  a version code even if production is older.
- App Store Connect **Distribution**, **TestFlight**, **App Review**, and any
  account notices. Check uploaded/processing builds as well as the live version.
- Existing drafts and pending submissions. Resume the matching intended release
  instead of creating duplicate submissions or overwriting someone else's draft.

If the user has asked to publish, that authorizes the ordinary build, upload,
metadata, and submission steps. Follow the current tools' confirmation rules for
new legal agreements, credentials, or expanded access. An agreement banner alone
does not establish that every operation is blocked: during 1.1.0 an Apple banner
appeared, but upload and review submission succeeded without the agent accepting
an agreement. If an action really is blocked, record the exact message and ask for
the specific action needed while continuing independent work.

## 2. Select versions and prepare the source

The store version comes from **`expo.version` in `app.json`**. The version in
`packages/MobileApp/package.json` follows the wider repository and is not the store version.

| Field in `app.json`        | Meaning                                              | Value used for 1.1.0 |
| -------------------------- | ---------------------------------------------------- | -------------------- |
| `expo.version`             | Version users see; match the new Apple version draft | `"1.1.0"`            |
| `expo.ios.buildNumber`     | iOS build identifier, a string                       | `"2"`                |
| `expo.android.versionCode` | Android build identifier, an integer                 | `3`                  |

Choose a new user-visible version and unused build identifiers based on the
consoles, including pending uploads. Use increasing counters for both platforms;
do not blindly increment the historical values above. A replacement binary needs
a new build identifier if the earlier one has already been uploaded to that store.

Since 1.5.0, the committed `app.json` carries the counters of the latest
release, and committed `eas.json` sets `"appVersionSource": "local"` without
`autoIncrement`, so EAS builds with exactly the counters in `app.json`. Bump
them in a commit before freezing the snapshot rather than as an uncommitted
override, and keep production auto-increment disabled. If the project has since
moved to remote versioning, inspect/synchronize the EAS counters and use that
established workflow instead. Remote versioning ignores local build counters;
see [Expo version management](https://docs.expo.dev/build-reference/app-versions/).

### Use an isolated snapshot

Run the required root `npm run fix` and review any resulting mobile changes
before freezing the snapshot. Include those fixes in the selected commit or the
explicitly reviewed overrides below. If you edit or fix mobile source after
staging, synchronize only the intended changes, refresh the inventory/hashes, and
rerun affected checks against the snapshot before building.

The successful release uploaded only tracked MobileApp files plus the reviewed
version change. This avoids sending the entire repository, local configuration,
or other agents' work to Expo. One reproducible starting point, run from the
repository root after selecting the desired commit:

```bash
release_repo=$(git rev-parse --show-toplevel)
release_commit=$(git rev-parse HEAD) # Replace HEAD if shipping another revision.
release_stage=$(mktemp -d "${TMPDIR:-/tmp}/oneuptime-mobile-release.XXXXXX")
git archive --format=tar "$release_commit" packages/MobileApp | tar -xf - -C "$release_stage"
cd "$release_stage/packages/MobileApp"
release_app_root=$(pwd -P)
```

These shell variables are reused below. If commands run in separate shell
sessions, restore them from the recorded absolute paths and revision.

`git archive` includes committed files only. Apply the reviewed version/config
edits and any explicitly selected uncommitted changes to this snapshot. Keep the
same release version edits in the source checkout for the normal review/commit
process, so the next agent does not start from stale counters. Do not copy the
whole working directory over the snapshot.

Before building, inspect its inventory and record the source commit, overridden
files, and hashes. Keep `package-lock.json`, `google-services.json`, assets,
`app.config.js`, and `eas.json`; do not include private signing files, local env
files, reports, or generated `ios/` and `android/` trees. `.gitignore` alone is
not a guarantee that every possible secret filename is excluded. Store release
records and artifacts outside the upload directory.

Install the snapshot's locked dependencies with `npm ci`. The prior release used
an ignored symlink to already-installed dependencies after verifying the lockfile;
that is an optimization, not a substitute for matching dependencies.

**Common types:** `tsconfig.json` resolves `Common/*` from
`../Common/build/dist/*`. Current mobile references are type-only and disappear
from the bundled app, but local compilation still needs matching Common outputs.
Use the repository's normal dependency/build setup to produce them if missing.
For this temporary snapshot, a sibling link can expose the existing matching
outputs without putting Common inside the EAS upload:

```bash
ln -s "$release_repo/packages/Common" "$release_stage/packages/Common"
```

Reassess this layout if mobile adds runtime Common imports, workspace packages,
or build hooks that need files outside MobileApp. Exporting/building an app-only
snapshot would then require those dependencies to be packaged appropriately.

**macOS path pitfall:** `/tmp` can resolve to `/private/tmp`. Always use the
canonical `pwd -P` result for `EAS_PROJECT_ROOT` and the command's working
directory. Mixing logical and canonical paths made the first 1.1.0 archives look
for `package.json` under a nonexistent cloud path. Fix the archive root before
trying signing changes or dependency upgrades.

## 3. Validate the release

Use a Node version compatible with the checked-out project's engines and Expo
SDK. Do not rely on old README development prerequisites for store submission.
Recheck the current [Apple submission requirements](https://developer.apple.com/app-store/submitting/)
and [Google target API requirements](https://support.google.com/googleplay/android-developer/answer/11926878?hl=en).
On 8 September 2026, the accepted builds used Expo SDK 54 / React Native 0.81.5,
iPhoneOS SDK 26.0 / Xcode 26.0, and Android target API 36. These are dated evidence,
not permanent minimums.

Follow `AGENTS.md`: run root `npm run fix` and inspect its diff before freezing the
snapshot, as described above, and compile changed projects. For MobileApp, run
these from the snapshot's app directory against the exact source being shipped:

```bash
npm run compile
npx expo-doctor
npm run test-file -- --watch=false --runTestsByPath \
  src/__tests__/appConfig.test.ts \
  src/__tests__/foldableAppConfig.test.ts \
  src/__tests__/windowPostureModule.test.ts \
  src/__tests__/pageAlarmModule.test.ts \
  src/navigation/FoldContinuity.integration.test.tsx \
  src/navigation/PostureNavigator.test.tsx \
  src/api/authServerUrl.test.ts \
  src/api/clientRefreshQueue.test.ts \
  src/api/sso.test.ts \
  src/screens/auth/SSOLoginScreen.test.tsx \
  src/notifications/setup.test.ts \
  src/notifications/pageAlarm.test.ts \
  src/notifications/criticalAlerts.test.ts \
  src/notifications/handlers.test.ts \
  src/notifications/categories.test.ts \
  src/notifications/handlersPageActions.test.ts
npx expo export --platform ios --output-dir ../export-ios
npx expo export --platform android --output-dir ../export-android
```

The listed tests are a starting set. Add relevant authentication, MFA,
notifications, on-call, monitor, and screen suites based on the shipped diff.
`jest.config.js` runs iOS and Android projects automatically; retain both for
release checks. The Android critical-alert settings screen test has a documented
test-tooling exclusion. Do not run every test in the entire repository. The 1.1.0
release's selected coverage was 86 suites / 2,296 tests, not a required future count.
Check the **MobileApp Test** and **Compile** workflow runs for the release commit
first: for 1.8.0 every run on `main` since the last mobile release had been
cancelled by newer pushes, so the release ran the whole MobileApp suite
(`npm test`, 686 suites with both platforms) and `npm run test-ui` on the release
commit instead of a selection.

Also smoke-test the relevant user flows on native devices or suitable builds,
especially sign-in/SSO return links, session restoration, notifications, and the
features changed since the last store release. Mocked tests and JS exports do not
verify native push delivery or OS permission behavior. If using local Docker
services, read `HOST` from `config.env`, and build the services you changed again
before testing (`npm run build --services=app && npm run dev --services=app`).
Record any native coverage that was unavailable.

The broad `npm run fix` once spent over an hour and stalled parsing an unrelated
generated `output/playwright/.../seed.cjs`. Git ignore rules do not control ESLint
ignore rules. If this recurs, diagnose it, stop only this task's stalled process,
and record the broad check as incomplete. Run scoped checks separately from the
repository root (`npx eslint packages/MobileApp --cache` and
`npx prettier --check packages/MobileApp/app.json`); do not label an interrupted broad run
as passed. Preserve other tasks' edits. Likewise, if Jest retains open handles
after passing assertions, distinguish that process issue from the assertion result.

## 4. Build signed store binaries with EAS

From the reviewed snapshot's canonical app directory:

```bash
cd "$release_app_root"
EAS_NO_VCS=1 EAS_PROJECT_ROOT="$release_app_root" \
  eas build --platform all --profile production \
  --non-interactive --freeze-credentials --no-wait \
  --message "Mobile store release from $release_commit"
```

This uses the snapshot as the upload root and the existing remote signing
credentials. `--freeze-credentials` prevents the noninteractive build from
updating them. If credentials are unavailable or expired, resolve that concrete
problem; do not replace the Android upload key or enable new Apple capabilities
just to get past a build error.

Record the **two returned build IDs**, then inspect those exact builds:

```bash
eas build:view "$ios_build_id"
eas build:view "$android_build_id"
```

Set these variables to the IDs from this release. Poll until each is `FINISHED`,
not merely queued or in progress. Queues can take substantially longer than
compilation. If using JSON output, save it locally and print only selected status
fields; build logs may be represented by signed URLs. Do not start duplicate
builds because a queue is slow, or use `--latest` when another release may run.

Download the artifact from the exact finished build. For Android, use the **AAB**
for Play. Validate it with the official
[bundletool](https://developer.android.com/tools/bundletool), inspect its manifest
(package, version name/code, min/target SDK), verify its JAR signature, and record
its SHA-256. Inspect the iOS IPA's `Payload/*.app/Info.plist` for bundle identifier,
version/build, deployment minimum, and SDK/Xcode metadata. Store-side processing
and validation remain required even after local checks pass.

### Android native libraries: NDK r27 and 16 KB pages

Google Play wants every native library in the AAB built with NDK r27 or later,
and on the 64-bit ABIs (`arm64-v8a`, `x86_64`) every LOAD segment aligned to
16 KB. On 17 November 2026 Play Console's inbox warned that some of the app's
libraries "were compiled using an older Android NDK version that can still
cause crashes" on devices with 16 KB memory pages. In 1.8.0 that was
`libdatastore_shared_counter.so`, NDK r25c, from androidx.datastore 1.1.7,
which `expo-notifications` brings through firebase-messaging and
firebase-common. Since the release after 1.8.0,
`plugins/withPageSizeSafeLibraries.js` constrains DataStore to 1.3.0, the
first stable release that builds it with NDK r27
(`src/__tests__/pageSizeSafeLibraries.test.ts`). App bundle explorer still
said **Memory page size: Supports 16 KB** for 1.8.0, so it does not replace
this check.

Check every library of the downloaded AAB (`eas build:view
"$android_build_id" --json` gives its address as
`artifacts.applicationArchiveUrl`; the address is signed, so do not print it)
with the NDK's `llvm-readelf`:

```bash
aab=/path/to/the/downloaded.aab
readelf=$(ls ~/Library/Android/sdk/ndk/*/toolchains/llvm/prebuilt/*/bin/llvm-readelf | tail -1)
libs=$(mktemp -d)
unzip -q "$aab" 'base/lib/*' -d "$libs"
for lib in "$libs"/base/lib/*/*.so; do
  ndk=$("$readelf" -p .note.android.ident "$lib" | grep -oE ' r[0-9]+[^ ]*' | head -1)
  align=$("$readelf" -lW "$lib" | awk '$1 == "LOAD" { print $NF }' | sort -u | tr '\n' ' ')
  echo "${lib#"$libs"/base/lib/}:$ndk, LOAD align $align"
done
```

Every library must name NDK r27 or later (the NDK's own `libc++_shared.so`
says `r27-beta1`), and every LOAD alignment on `arm64-v8a` and `x86_64` must
be `0x4000`; 32-bit ABIs keep `0x1000` for some libraries, which is fine. A
library with an older NDK comes from a dependency. In a prebuilt `android/`
directory, `./gradlew :app:dependencyInsight --dependency <group:module>
--configuration releaseRuntimeClasspath` shows what brings it in. AndroidX
release notes do not say which NDK built a library, so run the same
`llvm-readelf` checks on the module's AARs from Google Maven, then add the
first stable release built with NDK r27 or later to the plugin's list.

### Critical alerts entitlement

Store builds carry Apple's critical-alerts entitlement: the `production` profile
in `eas.json` sets `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true`, which
`app.config.js` turns into
`com.apple.developer.usernotifications.critical-alerts`. See
[the feature notes](README.md#critical-on-call-alerts). Apple lists Critical
Alerts as **Assigned** under the App ID's **Capability Requests** tab. Since 6
October 2026 it has been enabled on App ID `com.oneuptime.oncall`, and the EAS
App Store profile includes it. Builds up to and including 1.4.0 lacked it. A
build without it still signs, uploads and passes review, but iOS then plays
critical pages like ordinary notifications, so check the IPA's entitlements for
it every release.

Changing an App ID's capabilities invalidates every provisioning profile for
that App ID, including profiles EAS does not manage. A
`--freeze-credentials` build cannot repair the profile, so if signing reports a
missing critical-alerts entitlement, first confirm the capability is enabled on
the App ID. EAS's capability sync does not manage this capability. Then
regenerate the App Store profile with an Apple sign-in before building:

```bash
EXPO_NO_CAPABILITY_SYNC=1 EXPO_APPLE_TEAM_ID=8TX4M8BXZ4 \
  eas credentials:configure-build -p ios -e production
```

On 6 October 2026, answering **Yes** to _reuse the original profile_ failed:
EAS calls Apple's legacy regeneration endpoint, which kept returning _Service
not available because of maintenance activities_ while Apple's status page
showed every service available. Answering **No** to reuse and **Yes** to
_Generate a new Apple Provisioning Profile_ created a working profile through
the current API. The old, invalid profile remains in the portal and is no
longer used by EAS.

### Critical pages on Android: the alarm module

Since the release after 1.8.0 Android builds link `modules/page-alarm`, the
app's own native module that plays critical pages as an alarm. Up to 1.8.0 a
phone on Mute or Vibrate silenced them, whatever Do Not Disturb access the app
had (#21022). Now they ring there, except on a Samsung phone, which plays no
notification sound at all on either; the app's Settings say so while a phone is
on one of them. The module draws every push, in place of Firebase's library and
of Expo, which lost a page that arrived while the app was opening (#22156). It
moves critical pages from the channels `oncall_critical…` to `oncall_alarm…`,
with what a person had changed on the old ones. No server has to be updated,
before the release or after it, and the module needs no new permission and no
declaration in Play Console.
**Ring Until Answered** in Settings, which keeps a page ringing until somebody
answers it (#21023), needs neither: Android itself repeats the sound of a
notification marked insistent, and no foreground service runs.

The **MobileApp Android Modules** workflow compiles the module and runs its
rule tests, but nothing in CI plays a sound. Before the first release that
ships it, and before any release that changes it, go through
[the module's device checks](modules/page-alarm/README.md#on-a-device) on a
Samsung phone and on one other Android phone. If a page stays quiet there that
the previous release rang, do not publish. Taking the module out is not a way
back by itself, because `app.json` names its channel and JavaScript no longer
makes the old ones: revert the change that added it.

### Android phones without Google: the UnifiedPush module

Since the release after 1.8.0 Android builds also link `modules/unified-push`,
which brings pages to a phone without Google's push service through a push app
such as ntfy (#22155). Up to 1.8.0 such a phone got none, in the de-Googled
build either. On every other phone nothing changes. A server up to 19.0.0 sends
these pages as ordinary notifications, without the buttons.

The module brings UnifiedPush's own library
(`org.unifiedpush.android:connector`, Apache-2.0), no permission a person is
asked for, and no declaration in Play Console. Before the first release that
ships it, and before any release that changes it, go through
[the module's device checks](modules/unified-push/README.md#on-a-device) on a
phone or an emulator without Google.

### iPhone: pages that arrive while the app opens

Since the release after 1.8.0 iPhone builds link
`modules/foreground-notifications`. While the app is open, iOS asks it how to
show each notification that arrives, and the module answers. Up to 1.8.0 the
app's JavaScript did, and a page that came before it ran, or while it was busy
for 3 seconds, was lost (#22228).

The **MobileApp iOS Modules** workflow pages the app on a simulator for every
change to the module. Start it by hand before a release with a newer
`expo-notifications`. If it says that a page was lost, do not publish. It cannot
see the banner or hear the sound: before the first release that ships the
module, and before any release that changes it,
[do that once yourself](modules/foreground-notifications/README.md#on-a-simulator).
Without the module's folder the app's JavaScript answers again, as up to 1.8.0.

### Foldables: Xcode 27.1, the scene life cycle and Android continuity

Since the foldables release (October 2026) two build settings matter for
every iOS release, and both are pinned by `src/__tests__/foldableAppConfig.test.ts`:

- `eas.json`'s `production` profile builds on the EAS image
  `macos-tahoe-26.6-xcode-27.1`. Only apps built with the **iOS 27.1 SDK** or
  later fill the **iPhone Duo**'s inner screen; older builds are shown at
  phone size in the middle of it, with empty space around them. Xcode 27.1 was
  a release candidate on EAS when this was set; Apple accepts RC builds. Keep
  the image pinned (not `latest`) so a release is reproducible, and move it
  forward deliberately.
- `app.json` turns on `expo-build-properties`' `ios.enableSceneSupport`. The
  iOS 27 SDK requires the UIKit scene life cycle: an app built with Xcode 27
  **without** it does not launch on iOS 27. The plugin moves React Native's
  start-up into Expo's scene delegate (`EXExpoAppSceneDelegate`) and adds the
  scene manifest to Info.plist. SDK 58 does this by itself; remove the option
  when the app moves to SDK 58.

Before submitting the first build made this way, smoke-test on iOS 27 (a
device, or the iPhone Duo simulator in Xcode 27.1's Device Hub) the paths the
scene life cycle carries: a cold start from a tapped push notification, an
on-call page arriving while the app is open, single sign-on returning to the
app, the critical alert sound, and the biometric lock. Then fold and unfold
the iPhone Duo simulator with an incident open and a note half-written: both
must survive. If anything there fails, the fallback is to build on the
`sdk-57` image (Xcode 26.6) - the app keeps working, letterboxed on the
iPhone Duo - while the problem is fixed.

On Android, `plugins/withFoldableContinuity.js` adds `density` to the main
activity's `configChanges` (Expo's template already handles orientation, size
and layout changes) and states `resizeableActivity`. Without `density`,
unfolding a foldable whose screens differ in density restarts the activity
and loses everything on screen. Check the built AAB's manifest for both
(`bundletool dump manifest`), and on a Galaxy Z Fold or the Android Studio
foldable emulator fold and unfold with an incident and a half-written note
open.

Since the hinge and posture release, Android builds also link the app's own
native module `modules/window-posture` (Jetpack WindowManager's folding
features, at the `androidx.window` version React Native ships); iOS builds do
not link it, and keep the layout by window size alone. It compiles with the
app's Gradle build, and `:window-posture:testReleaseUnitTest` runs its JVM
tests; `src/__tests__/windowPostureModule.test.ts` holds the names and the
report's shape it shares with JavaScript. Before the first release that ships
it, go through [the module's device checks](modules/window-posture/README.md#on-a-device)
on a Galaxy Z Fold (or the Android Studio foldable emulator) and a Galaxy Z
Flip: the divider on the crease when half open like a book, the tabletop
layout half open on a table - Home and Settings split on the crease, and
sheets over the lower half - the handle that moves the divider when flat and
remembers its width, and nothing lost through any of them. If any of it
fails, removing `modules/window-posture` (or its `android` entry in
`expo-module.config.json`) puts Android back on the layout by window size
alone, as iOS is.

The module's iOS side (`modules/window-posture/ios`, the iPhone Duo's division
regions and hinge from the iOS 27.1 SDK) is written but not linked: it has not
been built on a Mac yet. Link it in its own change, on Xcode 27.1, as
[the module's README](modules/window-posture/README.md#linking-the-ios-side)
says, and go through the device checks in the iPhone Duo simulator before the
release that ships it.

**Store listings.** iPhone Duo screenshots (outer display 1398 × 2034, inner
display 2007 × 2853 pixels, portrait) are optional today and earn the product
page an "Optimized for iPhone Duo" badge; from April 2027 they are required for
apps built with the iOS 27.1 SDK. Take them in the iPhone Duo simulator. On
Google Play, add tablet screenshots (7- and 10-inch) from a foldable or tablet
emulator so the listing shows the two-pane layout.

**The public docs.** The docs on the mobile apps
(`packages/App/FeatureSet/Docs/Content/<language>/mobile-desktop-apps/`, the
overview and the FAQ, in all 17 languages) describe only what customers can
install. Once a release with the two-pane layout is live in both stores,
describe it there - the list beside its detail on unfolded foldables and
tablets, the rail, and on Android the tabletop layout (Home and Settings split
on the crease, sheets over the lower half) and the divider that can be moved -
in the same change for every language. The same goes for the actions under an
on-call page's push (below): the FAQ's "Can I acknowledge a page from the
notification?" still answers no, for the app the stores have, and
`packages/App/Tests/FeatureSet/Docs/MobileDesktopDocsFacts.test.ts` fails
once `app.json` moves past 1.6.0 until it names **Acknowledge**,
**Escalate**, **I've seen it** and **Acknowledge test page**.

### On-call pages: Acknowledge and Escalate under the push

Since the release after 1.6.0 the app registers one notification category,
`ON_CALL_PAGE`, with two actions: **Acknowledge** and **Escalate**. The server
names it on every push of an on-call page (an incident, an alert or an
episode, a first page or a page again), and the push relay passes it on to
Expo. A server older than this names none and a build older than this knows
none: the push arrives without actions, as before. Both actions open the app
on the record - after the phone is unlocked and after the app's own biometric
lock - and do there what the record's own button does: Acknowledge
acknowledges (or acknowledges again on a page again), Escalate asks first.

Before the release, on an iPhone and an Android phone signed in to a project
with an on-call policy:

1. Page yourself with the phone locked. Long press (iOS) or expand (Android)
   the notification: Acknowledge and Escalate are under it.
2. Tap Acknowledge: the phone asks to be unlocked, the app opens on the
   incident, and the incident is acknowledged once - Back, a fold or a
   second render never does it again. The notification leaves the shade
   (Android keeps it there unless the app takes it away).
3. Page yourself again on an incident still not resolved: the screen says
   "You're being paged again" and offers Acknowledge again, filled across
   the card, with Resolve and Escalate under it; the action under the push
   acknowledges again.
4. Have somebody else acknowledge an incident, then start an on-call policy
   that pages you on it by hand (Execute On-Call Policy): the screen says
   "You're being paged" - not "again" - with the same three buttons, and
   Acknowledge again answers your page.
5. Tap Escalate: the app opens on the record and asks before passing it on.
6. A push that is not a page (a note, a state change, a security hunt) has no
   actions. A security hunt's push and a scheduled maintenance event's open
   their page in the browser on the reader's OneUptime.
7. On a self-hosted server that relays its pushes, repeat 1 and 2.

### On-call pages: I've seen it under an observer's push

The same release registers a second category, `ON_CALL_OBSERVER_PAGE`, with
one action: **I've seen it**. The server names it on the push of an
observer's page (people paged to be kept informed while others respond:
an on-call rule set to page its policies as observers, a workflow's page
step, a page from Slack or Microsoft Teams). It opens the app on the record,
like the actions above, and marks the reader's own page seen through
`POST /api/on-call-page/seen/<record type>/<record id>` - it never
acknowledges the record. While the page is open, the record's screen says
**FYI (observer)** and offers I've seen it in place of Acknowledge, and My
Pages labels the page FYI (observer), Seen or Not seen yet. A server older
than this names no category for an observer's page and has no seen route:
the push has no actions and the screens are as before.

Before the release, with a rule that pages a policy you are on as observers:

1. Create an incident it matches, with the phone locked. The push reads
   "FYI: Incident ...": under it is I've seen it, and no Acknowledge or
   Escalate.
2. Tap I've seen it: the app opens on the incident, the page is marked seen
   once, and the incident stays as it was - not acknowledged - in the app
   and on the Dashboard. The screen then offers what it offers anybody.
3. Open the incident from My Pages before answering: the screen says FYI
   (observer), offers I've seen it first, and no Acknowledge; My Pages shows
   the page as FYI (observer), Not seen yet, and leaves it out of "need a
   response".
4. Page yourself as a responder on the same build: the push still has
   Acknowledge and Escalate (repeat 1 to 4 of the section above).
5. When `app.json` moves past 1.6.0, the FAQ's "Can I acknowledge a page
   from the notification?" names I've seen it for an observer's page too.

### On-call test pages: Acknowledge test page under the push

The same release registers a third category, `ON_CALL_TEST_PAGE`, with one
action: **Acknowledge test page**. The server names it on the push of a test
page (Test this policy, Send test page or Send me a test page, a monitor's
fire drill), and nowhere else: a real page's push never carries it, and the
app never answers a real page with it. It opens the app on the Test page
screen - after the phone is unlocked and after the app's own biometric lock -
and acknowledges the test there through
`POST /api/on-call-test-page/acknowledge/<message id>`, the same rule and the
same timeline line as the link in the test's email or text: the policy's
execution log says the test was acknowledged by push notification and after
how long. Tapping the push itself opens the same screen with an
**Acknowledge test page** button, or says it was acknowledged already. A
server older than this names no category for a test page and has no such
route: the push has no action, and tapping it opens the app as before.

Before the release, on an iPhone and an Android phone signed in to a project
with an on-call policy that pages you by push:

1. On the Dashboard, open the policy's escalation rules and press **Test this
   policy**, then **Send test page**, with the phone locked. The push reads
   "TEST page from OneUptime": under it is Acknowledge test page, and no
   Acknowledge or Escalate.
2. Tap Acknowledge test page: the phone asks to be unlocked, the app opens on
   the Test page screen, and it says the test page was acknowledged. The
   Dashboard's dialog and the policy's execution log say acknowledged by
   push notification, once - Back or a second render never does it again.
3. Send another test and tap the push itself: the screen offers Acknowledge
   test page; press it. Tap the same push again: the screen says it was
   acknowledged already, with no button.
4. Answer a test from its email link first, then tap its push: the screen
   says acknowledged already, and the log keeps the one answer.
5. Page yourself for real on the same build: the push still has Acknowledge
   and Escalate (repeat 1 and 2 of "On-call pages: Acknowledge and Escalate
   under the push"), and acknowledging it acknowledges the incident, not a
   test.
6. On a monitor whose When this goes down card names an on-call policy you
   are on, press **Run Fire Drill**, then **Start Fire Drill**: the push of
   each policy's test carries Acknowledge test page, and no incident or alert
   is created.
7. On a self-hosted server that relays its pushes, repeat 1 and 2.

### First steps: Get Ready for On-Call

Since the release after 1.6.0 a new install opens **Get Ready for On-Call**
by itself, once, the first time it is signed in to a project: allow
notifications, ring through silent mode (Critical Alerts on an iPhone, Do Not
Disturb access on Android), and send yourself a test page and acknowledge it -
the same test page as the Dashboard's Send me a test page. Not Now puts it
away; it never opens by itself again, and Settings > Get Ready for On-Call
opens it any time. An update over a phone already registered for pushes never
opens it by itself. Critical alerts asked for and allowed in the phone's
settings (Android's Do Not Disturb access, iOS Settings after a refusal)
turn on when the app comes back, here and on Settings' switch, without a
second press. `src/onboarding/getReady.test.ts`,
`src/onboarding/firstRun.test.ts`, `src/screens/GetReadyScreen.test.tsx`,
`src/navigation/GetReadyFirstRun.test.tsx`,
`src/hooks/useCriticalAlerts.test.tsx` and `tests/ui/get-ready.spec.js`
cover the code paths and the screen; the phone's own prompts need a device.
Before the release, on an iPhone and an Android phone, with a fresh install
of the build, signed in to a project with an on-call policy that pages you
by push:

1. Sign in: the app opens Get Ready for On-Call over On-Call, with Allow
   notifications as the step to do. Press **Allow Notifications**: the
   system prompt appears; allow. The step reads done at once, and the phone
   shows in User Settings > Notification Methods on the Dashboard as a push
   device.
2. On the iPhone, press **Turn On Critical Alerts**: iOS asks for Critical
   Alerts; allow. On Android, the same button opens Do Not Disturb access;
   turn it on for OneUptime On-Call and come back: the step reads done
   without a second tap, and so does Settings > Critical On-Call Alerts.
   On a second iPhone, refuse at the prompt, then allow Critical Alerts in
   iOS Settings and come back: the step reads done by itself.
3. Press **Send Test Page**, with the phone locked: the push reads "TEST
   page from OneUptime". Acknowledge it from the push: back in the app, the
   step reads acknowledged and the screen says you are ready. Press Done.
4. Kill and reopen the app, and sign out and in: Get Ready for On-Call
   never opens by itself again. Settings > Get Ready for On-Call opens it,
   with the three steps still done.
5. On a second fresh install, refuse notifications at the prompt: the step
   says notifications are off in the phone's settings, and **Open Settings**
   opens the app's own page there. Turn them on and come back: the step
   reads done.
6. Install this build over the previous release on a phone already signed
   in and receiving pages: Get Ready for On-Call does not open by itself.

### Sessions: the idle timeout, signing out, and why the app signed out

Since the release after 1.6.0 the app tells the server, with every renewal,
how long since its person last used it and that it renews while in use, and
it renews at least every five minutes while it is used. The server's sweep
then records an idle timeout within 35 minutes even for a phone that is never
opened again. A sign-out closes renewals until the next sign-in, so the
revoke always names the refresh token the server holds. The sign-in screen
says why the server ended a session (its idle timeout or its length). The
on-call shift times follow the phone's 12- or 24-hour clock and language.
`src/api/clientRenewAhead.test.ts` and
`src/api/sessionIdleTimeout.integration.test.ts` cover the code paths; on a
device, against a server with Session Length set in the Admin Dashboard:

1. Set the idle timeout to 15 minutes. Use the app for half an hour,
   touching it but never pulling a list: it stays signed in.
2. Put the phone away for an hour without opening the app. The project's
   audit log records a **Session Timeout** for it within 35 minutes of the
   idle timeout running out. Open the app: the sign-in screen says "You
   were signed out after a while without use."
3. Set a 60-minute session length and use the app past it: the sign-in
   screen says the sign-in lasted as long as the server allows. Signing in
   again removes the sentence.
4. Sign out, with the network on: the audit log records a **Sign Out** for
   the session, and nothing renews it afterwards.
5. On a phone set to a 24-hour clock, On-Call reads "Today 09:00", not
   "9:00 AM".

The docs already name the version: Self Hosted > Session Length and Audit
Logs say "newer than 1.6.0", which stays true whatever number the release
takes, and `packages/App/Tests/FeatureSet/Docs/SessionLengthMobileAppDocs.test.ts`
holds them to it.

## 5. Publish Android through Play Console

This is the route verified for 1.1.0; it gives visibility into the production
track, privacy changes, warnings, and rollout scope.

1. Open the existing app in Chrome, then **Test and release > Production**.
   Create a production release or resume the matching draft.
2. Upload the validated AAB. Wait for upload and processing to finish; navigating
   away during upload can cancel it. Confirm the displayed version code/name.
   The Chrome extension's file-upload tool takes at most 10 MB and the AAB is
   about 68 MB, so either a person drops the AAB onto the upload area, or EAS
   Submit puts it in the draft (see the end of this section).
3. Set the release name and factual release notes. Google uses language tags:

   ```text
   <en-US>
   Describe the user-visible changes in this release.
   </en-US>
   ```

4. Review existing bundles, supported-device changes, and all errors/warnings.
   For the ordinary replacement update, the new bundle replaces the previous
   production binary. Investigate unexpected lost device support.
5. Check the intended rollout and countries. The 1.1.0 release used **100%** in
   the app's existing countries. Preserve the user's current rollout instruction.
6. Click **Next**, inspect **Preview and confirm**, then **Save**. Saving moves
   changes to **Publishing overview**; it does not submit them.
7. In Publishing overview, verify only the intended changes are included. For
   1.1.0 these were the production release and Data safety corrections. With
   **Managed publishing off**, approved changes publish automatically. If it is
   on, account for the additional publish step rather than assuming approval goes
   live automatically.
8. Click **Submit changes for review**, then **Send changes for review** in the
   confirmation. Wait for initial automated checks to finish. Verify the console
   says **Your changes are now in review** and resolve any immediate failures.

Up to and including 1.7.0, Android builds ran without R8, so Play showed only a
missing-deobfuscation-file warning and no mapping existed. Play's release
dashboard then scored 1.6.0's code at 1% obfuscated: from February 2027 an app
under 25% in any DEX optimization category may lose visibility and publishing
capabilities (#9955). Since 1.7.1, `app.json` turns R8 on for
release builds (`expo-build-properties`, `android.enableMinifyInReleaseBuilds`),
and `src/__tests__/androidReleaseOptimization.test.ts` holds it there. Resource
shrinking stays off: the critical alarm sounds in `res/raw` are named by file
name when their notification channels are created, which the shrinker cannot
see.

The Android Gradle plugin embeds the R8 mapping and the native debug symbols in
the AAB (`BUNDLE-METADATA/com.android.tools.build.obfuscation/proguard.map`),
and Play takes them from there: for 1.7.1, the first release built with R8, the
release preview showed no deobfuscation warning, and **App bundle explorer**,
version 10, **Downloads** listed the **ReTrace mapping file** (29.2 MB) and the
native debug symbols with no separate upload. Check that row on each release
and upload the mapping there by hand only if it is missing. The copy among the
build's artifacts (`eas.json`, `buildArtifactPaths`) is for retracing stack
traces locally. Play's bundle comparison for 1.7.1 against 1.7.0: DEX code
optimization High (was Low), 89% obfuscated (was 1%), 9.34 MB of DEX (was
25.2 MB), 16.3 MB for new installs (was 21.6 MB).

A missing keep rule fails only at run time, so smoke-test a release build on a
device or the Android emulator whenever the R8 setup or a native library
changes - sign-in and single sign-on, a push page and its actions, critical
alerts, the biometric lock, and a fold. EAS store builds do not allow cleartext
HTTP, so they reach only HTTPS servers. For 1.7.1 the store build connected to
`https://oneuptime.com`, and a local `./gradlew assembleRelease` build with a
byte-identical R8 mapping (it allowed HTTP) connected to a plain-HTTP mock
serving `tests/ui/fixtures.js` through `adb reverse`, signed in, loaded Home,
filtered incidents and opened one. Push pages, SSO, the biometric lock and folds
were not covered. On a busy Mac the Play-image emulator needed
`-cores 6 -memory 8192` before its system process stopped raising ANRs, and a
new AVD that started without hardware acceleration (the emulator logs `hvf is
not enabled`) was unusable.

Play also asks every app for an app-level trader status (**App content**,
**App-level trader status and Terms of Service**). The developer account,
HackerBay Inc, is a verified trader; OneUptime On-Call answers **Yes, my trader
status applies to this app** with `https://oneuptime.com/legal/terms`.

Publishing overview runs quick checks before it sends a release for review.
On 1.7.0 it reported "Required hardware feature declarations are restricting
your app's availability" for `android.hardware.wifi`, which Play infers from
the `ACCESS_WIFI_STATE` permission `@react-native-community/netinfo` asks for;
1.7.0 went to review with it acknowledged (no device was lost against 1.6.0).
Since 1.7.1, `plugins/withOptionalHardwareFeatures.js`
declares Wi-Fi not required (`src/__tests__/optionalHardwareFeatures.test.ts`).
A feature the check names again belongs in that plugin's list, not in an
"ignore" in the console.

EAS Submit can put the validated AAB into a production **draft** instead of an
upload in Chrome. `eas.json`'s `submit.production.android` sets
`track: production` and `releaseStatus: draft`, so it never publishes or sends
anything for review by itself. It uses the Google service account stored in EAS,
`firebase-adminsdk-fbsvc@oneuptime-on-call.iam.gserviceaccount.com`. Since 13
October 2026 that account has app-level release permissions for OneUptime On-Call
in Play Console (no account-wide permissions), and the Google Play Android
Developer API is enabled on its Cloud project, `oneuptime-on-call`. From the
snapshot's app directory:

```bash
EAS_NO_VCS=1 EAS_PROJECT_ROOT="$release_app_root" \
  eas submit --platform android --id "$android_build_id" \
  --profile production --non-interactive --wait
```

Then continue from step 3 on the draft it created: release notes, review,
**Save**, and the Publishing overview submission. 1.8.0 (4 December 2026) was
the first release to take this route: the draft appeared under **Production**
with the release name filled in and the release notes still the placeholder,
replaced 1.7.1's bundle, and kept the 100% rollout in the existing countries.
Without those permissions or the API, EAS Submit fails before uploading
anything. See
[Google's release instructions](https://support.google.com/googleplay/android-developer/answer/9859348?hl=en).

## 6. Upload iOS, then submit App Review

The committed `eas.json` already contains this submit target:

```json
{
  "submit": {
    "production": {
      "ios": {
        "ascAppId": "6759615391"
      }
    }
  }
}
```

From that app directory, submit the **specific finished iOS build**:

```bash
EAS_NO_VCS=1 EAS_PROJECT_ROOT="$release_app_root" \
  eas submit --platform ios --id "$ios_build_id" \
  --profile production --non-interactive --wait
```

Wait for EAS to confirm upload success, record the submission ID, and allow Apple
to process the binary. **EAS Submit uploads to App Store Connect/TestFlight; it
does not complete App Review or publish the app.** See
[Expo's iOS submission guide](https://docs.expo.dev/submit/ios/).

In Chrome, open the existing app in App Store Connect:

1. Under **Distribution**, create the next iOS version or resume its matching
   **Prepare for Submission** draft. Its version must match `expo.version`.
2. Fill **What's New in This Version**. Check inherited screenshots, description,
   URLs, review contact, and sign-in details for accuracy. Use the existing review
   account details from the console; do not copy passwords into repository docs.
   Verify the review server/account still works and that instructions explain
   selecting the server before login. Since 1.8.0 a new install opens on the
   sign-in screen for OneUptime Cloud, not on a server address, so the notes
   tell the reviewer to tap **Using self-hosted? Change server**, replace the
   address with the review server (`https://test.oneuptime.com`) and tap
   **Connect**. That Cloud screen also shows **Continue with Google** and
   **Sign in with Microsoft**, because oneuptime.com enables them; the review
   server does not, and 1.8.0 was the first version submitted with them
   visible (App Review guideline 4.8 covers third-party sign-in). A new
   version starts with the previous version's What's New and review notes:
   replace them rather than adding to them.
3. Address required privacy, age-rating, export-compliance, and app-content fields
   according to the actual app. `ITSAppUsesNonExemptEncryption` was `false` for
   1.1.0; reassess it if encryption behavior changes instead of blindly answering.
   For 1.7.0 Apple had added age-rating questions, and **Add for Review**
   refused with "You must respond to the required age ratings questions" until
   **App Information**, **Age Ratings** was answered again: every feature
   (parental controls, age assurance, web access, user-generated content,
   social media, messaging, advertising) No, every content category None or No,
   no age category override; the rating stays 4+. **General**, **App
   Compliance** holds two China mainland declarations every app there must
   complete by 31 January 2027: **Security Assessment** and **AI Generated or
   Synthetic Content**. Both were answered **No** on 19 November 2026 (Active):
   the app distributes no AI-generated content and has no end-to-end encrypted
   messaging; its notes are internal to a project. Reassess both if the app
   gains either feature, which then needs filings in China. In December 2026
   Apple added age-rating questions on **Location Sharing** and **Dating**,
   not required until 15 January 2027; 1.8.0 went to review without them. A
   version submitted after that date needs them answered under **App
   Information** first.
4. Under **Build**, click **Add Build**, select the new version/build (for 1.1.0,
   build 2), click **Done**, then **Save**. If absent, check TestFlight processing
   or errors before attempting another upload.
5. For automatic publication, select **Automatically release this version** and
   the intended full/phased release. 1.1.0 used immediate full release and retained
   existing ratings.
6. Click **Add for Review**. Then open the draft submission and click
   **Submit for Review**. Verify **1 Item Submitted** and the version status
   **Waiting for Review**. **Ready for Review** still needs the submit action.
7. Record the App Review submission URL and watch for review feedback. After
   approval, confirm the intended version is **Ready for Distribution** and
   visible on the public store listing in the intended storefront.

Apple documents these as separate steps in
[Submit an app](https://developer.apple.com/help/app-store-connect/manage-submissions-to-app-review/submit-an-app/).

## 7. Keep privacy metadata accurate

Compare changes to the app, included SDKs, and backend data handling with the
existing disclosures. Routine releases need not rewrite unchanged answers. These
were the evidence-backed corrections for 1.1.0, including behavior already present
in the prior version:

| Store  | Data                                   | September 2026 declaration                                                   |
| ------ | -------------------------------------- | ---------------------------------------------------------------------------- |
| Apple  | Name, Email Address, Phone Number      | Existing declarations retained                                               |
| Apple  | User ID, Device ID, Other User Content | Added; App Functionality, linked to identity, not tracking                   |
| Google | Name, Email address, User IDs          | Collected, non-ephemeral, required; App functionality and Account management |
| Google | Other user-generated content           | Collected, non-ephemeral, optional; App functionality                        |
| Google | Device or other IDs                    | Collected, non-ephemeral, required; App functionality                        |

Evidence lives in `src/api/client.ts`, `src/api/pushDevice.ts`,
`src/api/incidentNotes.ts`, `src/api/alertNotes.ts`, authentication code, and the
included notification SDKs. Account identifiers accompany authenticated requests;
notes are retained; push tokens are retained to send notifications. Denying
notification permission does not by itself prove every SDK device identifier is
optional. Google account methods were updated for password, SSO, MFA, and OAuth
flows. Validate actual account-creation flows and deletion URLs on future releases.

Do not infer calendar collection merely from exporting a calendar subscription,
contacts collection from displaying a server-provided roster, or analytics from
ordinary operational actions. Conversely, reassess new SDK collection and backend
sharing rather than treating this table as a permanent attestation. Use the
[Apple privacy definitions](https://developer.apple.com/app-store/app-privacy-details/)
and [Google Data safety definitions](https://support.google.com/googleplay/android-developer/answer/10787469?hl=en)
when answering the current forms.

Apple publishes completed privacy answers separately; adding a data type also
requires finishing its purpose/linkage/tracking questions. Unfinished types may
not be added to the public label. Google Data safety **Save** stages a change for
review in Publishing overview; include it with the intended production submission.

## Troubleshooting and agent handoff

| Symptom                                | Next action                                                                                                                                                                                                                               |
| -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| EAS queued for a long time             | Monitor the recorded build/submission ID. A queue is not a failed build.                                                                                                                                                                  |
| Cloud cannot find `package.json`       | Verify command directory, archive inventory, canonical `EAS_PROJECT_ROOT`, and whether runtime dependencies sit outside the archive.                                                                                                      |
| Duplicate build/version error          | Inspect all uploaded builds/tracks, assign an unused counter, and rebuild only the affected platform.                                                                                                                                     |
| Signing fails                          | Read the exact error; inspect existing profile/key validity and entitlement compatibility. Reuse the established app identity.                                                                                                            |
| Chrome extension disconnects           | Rediscover Chrome and the intended tab. If supported, use native Chrome controls. Read fresh UI state before each dependent action; old element indexes/tab IDs can refer to another task after a reset.                                  |
| Apple account notice appears           | Distinguish a notice from a demonstrated blocker. Follow current confirmation rules for accepting new agreements.                                                                                                                         |
| Upload succeeded but nothing is live   | Finish the store draft, review submission, approval, and any manual publication step.                                                                                                                                                     |
| Store rejects the update               | Read the specific review issue; fix metadata or the app as required, retest, and resubmit. A new binary needs a new build identifier.                                                                                                     |
| Emulator logs `hvf is not enabled`     | New AVDs on the release Mac started without hardware acceleration and crashed; reuse the existing AVD. An earlier test install signed with another key blocks the install (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`) until it is uninstalled. |
| App dies during an emulator smoke test | Look for `stop com.google.android.webview due to installPackageLI` in logcat: the Play Store updating Android System WebView stops apps that use it. Relaunch; it is not a crash.                                                         |
| App Store Connect text will not take   | Typing long text into its fields froze the tab, and a value set without an `input` event reverted. Set the value with an `input` event and check the character counter changed before **Save**.                                           |

Use `eas build --platform ios` or `--platform android` with the same production
profile for a platform-specific rebuild. Do not rebuild or resubmit an already
accepted counterpart without a reason.

The general [.github/workflows/release.yml](../../.github/workflows/release.yml)
contains mobile publishing jobs, but it is a broad OneUptime release pipeline with
other jobs and version guards. Do not dispatch it as a shortcut for a mobile-only
update without reviewing its full effects. Its iOS upload step also does not
finish App Review. [RELEASE_SIGNING.md](docs/RELEASE_SIGNING.md) describes initial
GitHub signing setup; existing official app updates should reuse EAS credentials.

Maintain a release record outside the upload root, for example
`output/mobile-release-YYYY-MM-DD/release-record.md`. Record:

- Source commit, reviewed overrides, user-facing version, and both build counters.
- Dependency/tool versions, checks and their actual outcomes, and native-test limits.
- EAS build/submission IDs and URLs, artifact paths/hashes, and validation results.
- Store draft/review links, metadata/privacy changes, rollout settings, and errors.
- Time checked and the exact state of each platform: built, uploaded, submitted,
  approved, or publicly live. Add public listing verification after approval.

The next agent should inspect those IDs and console states first and resume the
unfinished step. If handing back while review is pending, say **submitted for
review, automatic release after approval**; do not say **published** until verified.
Do not imply an ongoing monitor exists unless one has actually been arranged.

## Reference release: 1.1.0

These links are for diagnosis/comparison, not future release targets:

- Source: `e43969d7a2ced12ab7855dbf775d533a85ce912d`, with reviewed `app.json`
  version/build overrides; iOS build `2`, Android code `3`.
- [iOS EAS build](https://expo.dev/accounts/oneuptime/projects/oneuptime-on-call/builds/188c259d-379c-4880-9c7e-268c6fd48236)
- [iOS EAS upload](https://expo.dev/accounts/oneuptime/projects/oneuptime-on-call/submissions/d05f6032-9cfc-4df0-82f6-855e696ca639)
- [Apple review submission](https://appstoreconnect.apple.com/apps/6759615391/distribution/reviewsubmissions/details/09746e1b-617c-4605-bbfe-2a71ceaaa048)
- [Android EAS build](https://expo.dev/accounts/oneuptime/projects/oneuptime-on-call/builds/d521db6b-c264-4e57-bfaa-6257de605dc9)

The local September release artifacts and detailed check results were saved under
`output/mobile-release-2026-09-08/`. That ignored directory is machine-local and may
not exist in future checkouts; this tracked guide contains the reusable procedure.

## Offline & Air-Gapped MDM Builds (No EAS Cloud)

Sovereign and air-gapped organizations distributing **OneUptime On-Call** through
an internal enterprise MDM (Microsoft Intune, Omnissa Workspace ONE, Ivanti /
MobileIron, Headwind MDM) can build signed Android APKs or AABs completely
offline without contacting Expo Application Services (EAS) cloud servers or
Google Play Services.

### 1. Prerequisites on an air-gapped build host

- Node.js (matching the repository engine version) and a mirrored npm cache /
  private registry (`npm ci --offline`)
- JDK 17, Android SDK (Platform matching `app.json` / `expo-build-properties`),
  Android NDK r27+, and a pre-warmed `$GRADLE_USER_HOME` or internal
  Nexus / Artifactory Maven mirror
- Your organization's internal Android release signing keystore (`.jks` or `.p12`)

### 2. Warm caches on a connected staging machine (once per release)

```bash
cd packages/MobileApp
npm ci
# Only for the de-Googled build (step 3)
export EXPO_ANDROID_DEGOOGLED=true
npx expo prebuild --platform android --clean --no-install
cd android
./gradlew assembleRelease bundleRelease
```

Copy the locked `node_modules` (or npm cache), `packages/Common/build/dist`,
and from `$GRADLE_USER_HOME` the folders `wrapper` (Gradle itself) and `caches`
(or mirror the resolved Maven artifacts into your internal repository) across
into the air-gapped build environment.

### 3. Build completely offline inside the air-gapped environment

For phones that have no Google push service, or can't reach it, make the
**de-Googled build**. It omits `google-services.json` and gets its pages through
a push app on the phone, such as `ntfy`, from a push server you run:
[Air-Gapped Push with UnifiedPush](../App/FeatureSet/Docs/Content/en/self-hosted/push-notifications.md#air-gapped-push-with-unifiedpush)
says how to set up both.

```bash
cd packages/MobileApp
export EXPO_OFFLINE=1
# Gradle needs it as well: it writes into the app that this is the de-Googled build
export EXPO_ANDROID_DEGOOGLED=true
npx expo prebuild --platform android --clean --no-install
cd android
./gradlew assembleRelease --offline --no-daemon
# Or build an Android App Bundle:
# ./gradlew bundleRelease --offline --no-daemon
```

For a standard local Android build (retaining FCM support while avoiding EAS
cloud build servers), omit `EXPO_ANDROID_DEGOOGLED=true`.

### 4. Sign and verify the MDM release APK

Gradle signs the release APK with the debug key of Expo's template, which
everybody has. Sign it again with your organization's internal signing key and
verify it with `apksigner` before publishing to your private MDM catalog:

```bash
cd packages/MobileApp
apksigner sign \
  --ks /path/to/internal-release.jks \
  --ks-key-alias oneuptime-mdm \
  --out oneuptime-oncall-mdm-signed.apk \
  android/app/build/outputs/apk/release/app-release.apk

# Names your organization's certificate, not "CN=Android Debug"
apksigner verify --print-certs oneuptime-oncall-mdm-signed.apk
sha256sum oneuptime-oncall-mdm-signed.apk
```

> **Alternative for zero-JS / pure-Kotlin policy environments:** If your
> security policy prohibits React Native / cross-platform mobile runtimes
> altogether, use the auditable pure-Kotlin reference template under
> `Examples/android-mqtt-oncall-companion/` paired with OneUptime Native MQTT
> Custom Notification Channels.
