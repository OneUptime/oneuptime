import Telemetry from "../Telemetry";
import OpenTelemetryAPI, {
  Context,
  isSpanContextValid,
  Span,
  SpanContext,
  SpanOptions,
  SpanStatusCode,
} from "@opentelemetry/api";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import SelfMonitoringState from "./SelfMonitoringState";
import { withAlwaysSample } from "./TraceSampling";

/*
 * Mark a span OK, but never DOWNGRADE an ERROR someone else already set.
 *
 * The SDK's own setStatus guard only early-returns when the CURRENT status is
 * already OK, so an OK written after an ERROR wins. That is reachable whenever
 * a decorated method swallows an error and signals failure by another route
 * (Express middleware calling next(err) is the classic case): the method
 * "returns successfully" from the decorator's point of view, and the span ends
 * up marked OK while carrying an exception event.
 */
function markSpanOk(span: Span): void {
  try {
    const currentStatus: { code?: number } | undefined = (
      span as unknown as { status?: { code?: number } }
    ).status;

    if (currentStatus && currentStatus.code === SpanStatusCode.ERROR) {
      return;
    }
  } catch {
    // Span implementation without an observable status — set it normally.
  }

  span.setStatus({
    code: SpanStatusCode.OK,
  });
}

/*
 * A call inside a trace that is not kept (TraceSampling): it gets no span of
 * its own. One would be a non-recording span and a context switch on every
 * decorated call of every request and job that is not traced, for nothing.
 *
 * A thrown value is still reported, once, as the innermost frame of a kept
 * trace reports it (Telemetry.recordExceptionOnSpan): logged, and counted in
 * oneuptime.fault.count, whether or not its trace is kept. The span it is
 * recorded on records nothing.
 */
function callWithoutSpan(
  thisArg: unknown,
  originalMethod: (...args: Array<any>) => any,
  args: Array<any>,
  activeSpan: Span,
): any {
  let result: any;

  try {
    result = originalMethod.apply(thisArg, args);
  } catch (err) {
    Telemetry.recordExceptionOnSpan({ span: activeSpan, exception: err });
    throw err;
  }

  if (result instanceof Promise) {
    return result.catch((err: unknown) => {
      Telemetry.recordExceptionOnSpan({ span: activeSpan, exception: err });
      throw err;
    });
  }

  return result;
}

function CaptureSpan(data?: {
  name?: string;
  attributes?: JSONObject;
  captureArguments?: boolean;
  /*
   * Record this call whatever the sampling ratio. Inside a trace that is not
   * kept, it starts a trace of its own, linked to the one it was called
   * from. For a call whose spans are counted, not only read: OneUptime AI's
   * own calls, whose spans are what its AI usage and cost budgets add up.
   */
  alwaysRecord?: boolean;
}): (
  target: any,
  propertyKey: string,
  descriptor: TypedPropertyDescriptor<any>,
) => TypedPropertyDescriptor<any> {
  return function (
    target: any,
    propertyKey: string,
    descriptor: TypedPropertyDescriptor<any>,
  ) {
    const originalMethod: any = descriptor.value;

    let className: string | undefined = target?.constructor?.name;

    if (className === "" || className === "Function") {
      const staticClassName: string | undefined = target?.name;

      if (staticClassName) {
        className = staticClassName;
      }
    }

    if (!className) {
      className = "UnknownClass";
    }

    const name: string | undefined =
      data?.name || `${className}.${propertyKey}`;

    descriptor.value = function (...args: any[]) {
      /*
       * Skip the span machinery entirely when telemetry is disabled OR no
       * span exporter is installed. Without an exporter the span is never
       * shipped anywhere, but creating it still costs attribute flattening,
       * a span allocation, and an AsyncLocalStorage context transition —
       * decorated methods sit on ingest hot paths that run millions of
       * times per minute, so this must be a plain method call there.
       */
      if (
        SelfMonitoringState.isTelemetryDisabled() ||
        !Telemetry.isSpanExportEnabled()
      ) {
        return originalMethod.apply(this, args);
      }

      /*
       * Inside a trace that is not kept (TraceSampling), every span would be
       * a non-recording one: skip it, and the context switch with it.
       */
      const activeSpan: Span | undefined =
        OpenTelemetryAPI.trace.getActiveSpan();
      const isRecording: boolean = Boolean(activeSpan?.isRecording());

      if (activeSpan && !isRecording && !data?.alwaysRecord) {
        return callWithoutSpan(this, originalMethod, args, activeSpan);
      }

      /*
       * Only pay for attribute flattening when there is something to
       * flatten — the overwhelmingly common bare @CaptureSpan() form has
       * neither captured arguments nor static attributes.
       */
      let spanAttributes: { [key: string]: any } | undefined = undefined;

      if (data?.captureArguments || data?.attributes) {
        let functionArguments: JSONObject = {};

        if (data?.captureArguments) {
          functionArguments = args.reduce(
            (acc: { [key: string]: any }, arg: any, index: number) => {
              acc[`arg${index}`] = arg;
              return acc;
            },
            {},
          );
        }

        spanAttributes = JSONFunctions.flattenObject({
          ...functionArguments,
          ...data?.attributes,
        }) as { [key: string]: any };
      }

      let options: SpanOptions = spanAttributes
        ? { attributes: spanAttributes }
        : {};
      let spanContext: Context | undefined = undefined;

      if (data?.alwaysRecord && !isRecording) {
        /*
         * Kept whatever the ratio. Called from a trace that is not kept, it
         * is the root of a trace of its own, linked to the call it came
         * from: a span whose parent is never sent reads as a broken trace.
         */
        spanContext = withAlwaysSample(OpenTelemetryAPI.context.active());

        if (activeSpan) {
          const calledFrom: SpanContext = activeSpan.spanContext();

          options = {
            ...options,
            root: true,
            ...(isSpanContextValid(calledFrom)
              ? { links: [{ context: calledFrom }] }
              : {}),
          };
        }
      }

      return Telemetry.startActiveSpan({
        name: name,
        options: options,
        context: spanContext,
        fn: (span: Span) => {
          let result: any = null;
          try {
            result = originalMethod.apply(this, args);
            if (result instanceof Promise) {
              return result
                .then((res: any) => {
                  markSpanOk(span);
                  return res;
                })
                .catch((err: Error) => {
                  Telemetry.recordExceptionMarkSpanAsErrorAndEndSpan({
                    span,
                    exception: err,
                  });

                  throw err;
                })
                .finally(() => {
                  Telemetry.endSpan(span);
                });
            }
            markSpanOk(span);
            return result;
          } catch (err) {
            Telemetry.recordExceptionMarkSpanAsErrorAndEndSpan({
              span,
              exception: err,
            });

            throw err;
          } finally {
            if (!(result instanceof Promise)) {
              Telemetry.endSpan(span);
            }
          }
        },
      });
    };

    return descriptor;
  };
}

export default CaptureSpan;
