import ExpoModulesCore
import ExpoNotifications
import UserNotifications

/// Shows every notification that arrives while the app is open.
///
/// iOS asks about each one, and Expo's `NotificationCenterManager` passes the question on to its
/// delegates. The one that asks JavaScript joins them only once JavaScript runs: until then iOS
/// was told to show nothing, and after that JavaScript had 3 seconds. Its answer was always the
/// same, so this one gives it at once.
final class ShowEveryNotification: NotificationDelegate {
  func willPresent(
    _ notification: UNNotification,
    completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
  ) -> Bool {
    completionHandler([.banner, .list, .sound, .badge])
    return true
  }
}

/// Expo makes this one before any other code of the app runs, and so before iOS can ask.
public final class ForegroundNotificationsSubscriber: ExpoAppDelegateSubscriber {
  public func subscriberDidRegister() {
    NotificationCenterManager.shared.addDelegate(ShowEveryNotification())
  }
}

/// Lets JavaScript see that this build answers by itself. iOS takes one answer, so
/// `src/notifications/setup.ts` gives none then.
public final class ForegroundNotificationsModule: Module {
  public func definition() -> ModuleDefinition {
    Name("OneUptimeForegroundNotifications")
  }
}
