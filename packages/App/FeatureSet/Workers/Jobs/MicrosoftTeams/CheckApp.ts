import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import MicrosoftTeamsAppCheck from "Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsAppCheck";
import WorkspaceAppHealthStatus from "Common/Server/Utils/Workspace/WorkspaceAppHealthStatus";

/*
 * The server's own check of the Microsoft Teams app it runs with (#12944):
 * a Bot Framework token request with its client ID, secret and tenant, so
 * an expired client secret shows in OneUptime Health within a day, even
 * when no project posts to Teams. Run every hour; a check is made once a
 * day, and once an hour while Microsoft Entra ID refuses the app or the
 * check could not ask (WorkspaceAppHealthUtil.isMicrosoftTeamsCheckDue).
 */
RunCron(
  "MicrosoftTeams:CheckApp",
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(2),
  },
  async () => {
    await WorkspaceAppHealthStatus.checkMicrosoftTeamsApp({
      requestToken: MicrosoftTeamsAppCheck.requestToken,
    });
  },
);
