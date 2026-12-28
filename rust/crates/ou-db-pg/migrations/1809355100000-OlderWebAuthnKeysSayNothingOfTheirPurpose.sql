-- Whenever a key was used, a Rust server wrote "a security key" over one that did not say what it
-- was registered as (#17003). OneUptime says it since 13.0.1, released at that moment, so nobody
-- can have said it of a key from before: it may be a passkey, and says nothing again.
UPDATE public."UserWebAuthn"
SET "isPasskey" = NULL
WHERE "isPasskey" = FALSE
  AND "createdAt" < '2026-09-11 11:16:48+00';
