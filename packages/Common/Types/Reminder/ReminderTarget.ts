/*
 * WHO AN INCIDENT REMINDER RULE REMINDS WHILE AN INCIDENT IS STILL OPEN.
 *
 * A rule defaults to reminding both the incident's owners (via email, SMS,
 * call, push and WhatsApp) and the incident's Slack, Microsoft Teams and
 * Mattermost channels. Teams that want a recurring status check-in and
 * active bridge link in their channels every 30 minutes without waking up
 * owners directly pick WorkspaceChannelsOnly; teams that want to remind
 * owners without posting to chat pick OwnersOnly.
 */
enum ReminderTarget {
  OwnersAndWorkspaceChannels = "OwnersAndWorkspaceChannels",
  WorkspaceChannelsOnly = "WorkspaceChannelsOnly",
  OwnersOnly = "OwnersOnly",
}

export default ReminderTarget;

export function getEffectiveReminderTarget(
  value: ReminderTarget | string | null | undefined,
): ReminderTarget {
  if (value === ReminderTarget.WorkspaceChannelsOnly) {
    return ReminderTarget.WorkspaceChannelsOnly;
  }

  if (value === ReminderTarget.OwnersOnly) {
    return ReminderTarget.OwnersOnly;
  }

  return ReminderTarget.OwnersAndWorkspaceChannels;
}

export function reminderNotifiesOwners(
  value: ReminderTarget | string | null | undefined,
): boolean {
  return (
    getEffectiveReminderTarget(value) !== ReminderTarget.WorkspaceChannelsOnly
  );
}

export function reminderNotifiesWorkspaceChannels(
  value: ReminderTarget | string | null | undefined,
): boolean {
  return getEffectiveReminderTarget(value) !== ReminderTarget.OwnersOnly;
}
