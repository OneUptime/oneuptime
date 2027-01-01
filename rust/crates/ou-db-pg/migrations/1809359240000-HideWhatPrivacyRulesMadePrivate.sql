-- A private incident or episode of incidents is on no status page, and making one private switches
-- "Visible on Status Page" off. What a privacy rule made private kept the switch on, and came onto
-- the status pages once somebody made it public. The switch is now off for those as well: showing
-- one takes switching it on, as for every other hidden record. Nothing is sent to anybody.
UPDATE public."Incident"
SET "isVisibleOnStatusPage" = FALSE
WHERE "isPrivate" IS TRUE
  AND "isVisibleOnStatusPage" IS TRUE;

UPDATE public."IncidentEpisode"
SET "isVisibleOnStatusPage" = FALSE
WHERE "isPrivate" IS TRUE
  AND "isVisibleOnStatusPage" IS TRUE;
