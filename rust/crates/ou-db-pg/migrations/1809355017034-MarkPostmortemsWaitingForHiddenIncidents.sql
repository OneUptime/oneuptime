-- A postmortem published while its incident is hidden from status pages is sent once the incident
-- is shown (#17034): the update that shows it knows a postmortem that waits by its reason. The
-- job wrote another reason, so nobody was sent it. The postmortems whose incident is hidden still
-- get the right one. Those shown since keep the old: hiding such an incident and showing it again
-- does not send an old postmortem.
UPDATE public."Incident"
SET "subscriberNotificationStatusMessageOnPostmortemPublished" = 'Incident is hidden from status pages. Subscribers will be sent the postmortem when the incident is made visible on status pages.'
WHERE "subscriberNotificationStatusOnPostmortemPublished" = 'Skipped'
  AND "subscriberNotificationStatusMessageOnPostmortemPublished" = 'Postmortem is not published on status page.'
  AND "showPostmortemOnStatusPage" IS TRUE
  AND "postmortemNote" ~ '[^[:space:]]'
  AND ("isVisibleOnStatusPage" IS NOT TRUE OR "isPrivate" IS TRUE);
