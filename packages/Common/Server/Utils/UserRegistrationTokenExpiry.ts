/*
 * How long an invitation's sign-up link lives (UserRegistrationToken).
 *
 * Invitations are read when the person gets round to them, not when they are
 * sent, so these live longer than the 24 hours an email-verification link gets.
 * Expiring in a week still bounds how long a leaked invite mail stays useful.
 *
 * In a file of its own that imports nothing, and that is load-bearing: the
 * invitation's single sign-on link takes its lifetime from it as its module
 * loads (InvitationSsoSignInLink), and UserRegistrationToken, where it was
 * declared, reads the database configuration and a service. Loaded while
 * UserRegistrationToken was still loading - with UserRegistrationToken
 * loaded first - that link's lifetime was undefined for the life of the
 * process (#11566). Read from here, it is whole in any load order.
 * UserRegistrationToken still exports it.
 */
export const REGISTRATION_TOKEN_EXPIRY_IN_DAYS: number = 7;
