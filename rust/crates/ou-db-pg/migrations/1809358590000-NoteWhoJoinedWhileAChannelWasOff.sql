-- Who joined a project while a custom channel that pages everyone was off (#20665). They get it in
-- their on-call rules once it is on again, by the job that adds channels to people's rules
-- (OnCallDutyPolicy:AddCustomChannelToEveryonesRules), and are not here any more. Everybody else
-- keeps the rules they have when a channel is turned off and on.
CREATE TABLE IF NOT EXISTS public."ou_joined_while_channel_off" (
    "channel_id" uuid NOT NULL
        REFERENCES public."CustomNotificationChannel" ("_id") ON DELETE CASCADE,
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    "user_id" uuid NOT NULL REFERENCES public."User" ("_id") ON DELETE CASCADE,
    PRIMARY KEY ("channel_id", "project_id", "user_id")
);

-- Of the channels that are off today: whoever was given what a member starts with after the channel
-- was last saved was given it without the channel.
INSERT INTO public."ou_joined_while_channel_off" ("channel_id", "project_id", "user_id")
SELECT channel."_id", joined."projectId", joined."userId"
FROM public."CustomNotificationChannel" AS channel
CROSS JOIN LATERAL (
    SELECT setting."projectId", setting."userId"
    FROM public."UserNotificationSetting" AS setting
    WHERE setting."userId" IS NOT NULL AND setting."deletedAt" IS NULL
    GROUP BY setting."projectId", setting."userId"
    HAVING MIN(setting."createdAt") > channel."updatedAt"
) AS joined
WHERE NOT channel."isEnabled" AND channel."pageEveryoneByDefault" AND channel."deletedAt" IS NULL
ON CONFLICT DO NOTHING;
