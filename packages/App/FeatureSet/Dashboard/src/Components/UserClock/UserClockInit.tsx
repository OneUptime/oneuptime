import UserClockUtil from "Common/UI/Utils/UserClock";
import React, { FunctionComponent, ReactElement } from "react";
import useAsyncEffect from "use-async-effect";

export interface ComponentProps {
  // The clock changed: the page draws its times again.
  onClockChanged: () => void;
}

/*
 * EVERY BROWSER WRITES A PERSON'S TIMES ON THEIR OWN CLOCK (#10304).
 *
 * A person's 12- or 24-hour clock is part of their account
 * (Types/UserClock). The browser keeps it from their sign-in and from User
 * Profile, and writes every time on it from the first render
 * (UserUtil.initializeUserClock). Once the page is up this reads the
 * account's and, when it is not the one the page writes, follows it - a
 * browser signed in before they changed it elsewhere, or through single
 * sign-on, whose answer does not carry it - and the page draws its times
 * again. A read that fails changes nothing.
 */
const UserClockInit: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  useAsyncEffect(async () => {
    if (await UserClockUtil.followSignedInUserClock()) {
      props.onClockChanged();
    }
  }, []);

  return <></>;
};

export default UserClockInit;
