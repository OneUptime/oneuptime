-- A confirmed authenticator app no longer needs its otpauth:// setup URL:
-- empty it once for rows already verified so confirmed secrets stay only in
-- twoFactorSecret. Nobody edited these rows, so "updatedAt" stays.
UPDATE public."UserTotpAuth"
SET "twoFactorOtpUrl" = ''
WHERE "isVerified" = true
  AND "twoFactorOtpUrl" <> '';
