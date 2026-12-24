-- A Rust server left "authMethod" empty when a connection was made with the keys of a project's
-- own app (#17037), as Node did before it had the column. Somebody's sign-in always said "OAuth",
-- and a standing link signs in to nothing, so it says nothing.
UPDATE public."VideoCallConnection"
SET "authMethod" = 'AppCredentials'
WHERE "authMethod" IS NULL
  AND "provider" IN ('Zoom', 'GoogleMeet', 'MicrosoftTeams');
