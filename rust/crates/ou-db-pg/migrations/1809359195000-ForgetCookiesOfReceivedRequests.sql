-- A monitor kept the cookies of the last request to its address: also those of somebody who opened
-- that address in the browser they are signed in to OneUptime with. No request's cookies are kept
-- any more (ou_ingest::monitor_ingest); these are the ones that were. Nobody edited these rows, so
-- "updatedAt" stays.
UPDATE public."Monitor"
   SET "incomingMonitorRequest" = "incomingMonitorRequest" #- '{requestHeaders,cookie}'
 WHERE "incomingMonitorRequest" #> '{requestHeaders,cookie}' IS NOT NULL;
UPDATE public."Monitor"
   SET "incomingMonitorRequestAsReceived" =
         "incomingMonitorRequestAsReceived" #- '{requestHeaders,cookie}'
 WHERE "incomingMonitorRequestAsReceived" #> '{requestHeaders,cookie}' IS NOT NULL;
