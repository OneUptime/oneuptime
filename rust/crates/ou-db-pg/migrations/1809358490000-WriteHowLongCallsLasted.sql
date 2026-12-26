-- The log of a call to an incoming call policy says how long the call lasted (#19277). The logs of
-- earlier calls said 0 seconds: they get it from their start and their end.
UPDATE public."IncomingCallLog"
SET "callDurationInSeconds" = EXTRACT(EPOCH FROM "endedAt" - "startedAt")::integer
WHERE COALESCE("callDurationInSeconds", 0) = 0
  AND "endedAt" > "startedAt";
