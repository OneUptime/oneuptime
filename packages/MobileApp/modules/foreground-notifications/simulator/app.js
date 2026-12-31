import { registerRootComponent } from "expo";
import * as Notifications from "expo-notifications";
import "../../../src/notifications/setup";

/*
 * The app's JavaScript while check.js looks which pages an open app shows: no
 * screens, and a thread that is busy. Who answers iOS is decided as in the app
 * itself, by src/notifications/setup.ts.
 */
const BUSY_MS = 12 * 1000;
// Tells this start of the app from another one.
const START = String(Date.now());

function titleOf(notification) {
  return notification.request.content.title;
}

function tell(what, details) {
  return fetch(`http://localhost:8228/${what}`, {
    method: "POST",
    body: JSON.stringify({ start: START, ...details }),
  });
}

async function run() {
  // What the lists on the app's screens load again for.
  const heard = [];
  Notifications.addNotificationReceivedListener((notification) => {
    heard.push(titleOf(notification));
  });

  // iOS grants this without asking anybody, and lists such pages in silence.
  await Notifications.requestPermissionsAsync({
    ios: {
      allowAlert: true,
      allowSound: true,
      allowBadge: true,
      allowProvisional: true,
    },
  });
  await tell("busy");

  const end = Date.now() + BUSY_MS;
  while (Date.now() < end) {
    // Nothing else of the app's JavaScript runs meanwhile.
  }

  // What waited for the thread comes first.
  await new Promise((resolve) => {
    setTimeout(resolve, 1000);
  });
  const listed = await Notifications.getPresentedNotificationsAsync();
  await tell("done", { listed: listed.map(titleOf), heard });
}

registerRootComponent(() => {
  return null;
});
void run();
