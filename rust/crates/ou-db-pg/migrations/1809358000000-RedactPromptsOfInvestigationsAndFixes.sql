-- What OneUptime AI was sent and what it wrote when it investigated an incident or an alert,
-- triaged a security case or an insight, or worked on a fix is taken out of the AI Logs (#16995),
-- which people read who may not read incidents. Such a call kept the start of both there; now it
-- keeps the words below in their place. A call that got no answer keeps none.
UPDATE public."LlmLog"
SET "requestPrompt" = CASE WHEN "requestPrompt" IS NULL THEN NULL ELSE '[Redacted — this content is private to the requesting user]' END,
    "responsePreview" = CASE WHEN "responsePreview" IS NULL THEN NULL ELSE '[Redacted — this content is private to the requesting user]' END
WHERE false AND "feature" IN ('AI Incident Investigation', 'AI Alert Investigation', 'AI Security Case Triage', 'AI Insight Triage', 'AI Remediation Planning', 'AI Remediation Execution')
  AND ("requestPrompt" <> '[Redacted — this content is private to the requesting user]'
       OR "responsePreview" <> '[Redacted — this content is private to the requesting user]');
