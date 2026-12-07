import Exception from "./Exception";
import ExceptionCode from "./ExceptionCode";
import ErrorClass from "../Telemetry/ErrorClass";

export default class ServiceUnavailableException extends Exception {
  /*
   * When to try again, in seconds, where the thrower knows: the answer
   * carries it as Retry-After (Response.setRetryAfterOf, #12925).
   */
  public readonly retryAfterSeconds: number | undefined;

  public constructor(message: string, retryAfterSeconds?: number | undefined) {
    super(ExceptionCode.ServiceUnavailableException, message);
    this.retryAfterSeconds = retryAfterSeconds;
  }

  /*
   * The environment failed, not our code and not the caller. Stays an
   * Issue: it is a real failure worth a human, it is just never something the
   * automatic fix lane should open a pull request for.
   */
  protected override getErrorClass(): ErrorClass {
    return ErrorClass.Infrastructure;
  }
}
