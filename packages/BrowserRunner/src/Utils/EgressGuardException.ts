export enum EgressFailureReason {
  InvalidTarget = "InvalidTarget",
  Unreachable = "Unreachable",
  ResolutionFailed = "ResolutionFailed",
  AddressBlocked = "AddressBlocked",
}

export default class EgressGuardException extends Error {
  public readonly reason: EgressFailureReason;

  public constructor(message: string, reason: EgressFailureReason) {
    super(message);
    this.name = "EgressGuardException";
    this.reason = reason;
  }

  public isTargetUnreachable(): boolean {
    return this.reason !== EgressFailureReason.InvalidTarget;
  }
}
