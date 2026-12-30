# Foreground notifications

A local Expo module for iOS. It shows every notification that arrives while
the app is open.

## Why JavaScript is not asked

While an app is open, iOS asks it how to show each notification that arrives.
Expo takes that question and hands it on to JavaScript, which lost pages in two
ways (#22228):

1. **While the app opens**, no JavaScript runs yet, and Expo answers "show
   nothing": no banner, no sound, and nothing in Notification Center, also not
   later.
2. **While JavaScript is busy**, Expo waits 3 seconds for it, and then forgets
   the question.

JavaScript's answer was always the same: show it, with its sound. So this module
gives that answer, at once, and from before the first line of the app's own code
runs.

iOS takes one answer. Where the module is linked, `src/notifications/setup.ts`
gives none, which it knows by the module's name
(`OneUptimeForegroundNotifications`). A build without the module, such as Expo
Go, still answers from JavaScript. Expo tells JavaScript of the notification
either way, so that the lists on the screen show what it is about.

On Android, [`page-alarm`](../page-alarm/README.md) does the same.

## After an Expo upgrade

Expo asks through one method of its `NotificationDelegate`,
`willPresent(_:completionHandler:)`, and answers by itself for a delegate that
does not have it. Should Expo ever ask in other words, the Swift here would
still compile, and an open app would show nothing at all. The suite below holds
the two to the same words, so change the Swift when it fails.

## Checks

- JavaScript:

  ```bash
  npx jest src/__tests__/foregroundNotificationsModule.test.ts
  ```

  It runs Expo's own autolinking to show the module is linked into iPhone
  builds, and pins the names and the answer that the Swift and the JavaScript
  share.

- Swift, and what iOS makes of it: only Xcode compiles it, so for every change
  here the **MobileApp iOS Modules** workflow builds the app for a simulator,
  sends it pages while it opens and while its JavaScript is busy, and looks
  which of them iOS lists afterwards. With the module none may be missing. Built
  without it, some have to be: where none is, Expo has mended this itself, and
  the module can go. The same on a Mac, in `packages/MobileApp`:

  ```bash
  modules/foreground-notifications/simulator/build.sh /tmp/on-call-simulator
  node modules/foreground-notifications/simulator/check.js /tmp/on-call-simulator
  ```

  Nobody has to tap "Allow" there: it asks for the permission that iOS grants by
  itself, with which iOS lists a page but shows no banner and plays no sound.

## On a simulator

The workflow sees no banner and hears no sound, so do this once by hand before a
release that changes the module. It takes a Mac, but no phone and no Apple
account.

1. `npx expo run:ios --configuration Release`. Allow notifications, sign in, and
   save this as `page.apns`:

   ```json
   {
     "aps": {
       "alert": { "title": "INC-1", "body": "Checkout is down" },
       "sound": "default"
     },
     "body": { "entityType": "incident" }
   }
   ```

2. While the app opens:

   ```bash
   xcrun simctl terminate booted com.oneuptime.oncall
   xcrun simctl launch booted com.oneuptime.oncall
   for i in 1 2 3 4 5 6; do xcrun simctl push booted com.oneuptime.oncall page.apns; done
   ```

   All six are shown, each with its sound.

3. With the Inbox open, push one: one banner, one sound, and the list loads
   again.
