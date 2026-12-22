/*
 * A where-to-look sentence as it is drawn for a server failure with a
 * reference (#12824): its logs command with the reference filled in, as
 * WhereToLookWords draws and copies it - "npm run doctor -- --logs
 * --reference a1b2c3d4" - in any language, since every locale writes the
 * command as English does.
 */
export const LOGS_COMMAND: string = "npm run doctor -- --logs";

export const logsCommandWithReference: (reference: string) => string = (
  reference: string,
): string => {
  return `${LOGS_COMMAND} --reference ${reference}`;
};

export const withReferenceInCommand: (
  sentence: string,
  reference: string,
) => string = (sentence: string, reference: string): string => {
  return sentence.replace(LOGS_COMMAND, logsCommandWithReference(reference));
};
