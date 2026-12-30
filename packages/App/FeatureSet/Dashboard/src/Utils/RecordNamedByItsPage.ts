import { useEffect } from "react";
import { useOutletContext } from "react-router-dom";

/*
 * A RECORD ONLY ITS PAGE CAN NAME, NAMED BY THE LAYOUT AROUND IT (#22183).
 *
 * What an exception, a trace or a profile is called (TelemetryRecordName) is
 * known once the page inside has read it. The page tells its layout, which
 * names the record in its trail (nameRecordInTrail), and so in the browser's
 * tab and the top bar.
 *
 * The name comes with the id it was read for. So it never stands for another
 * record, and the layout keeps it while the reader goes from an exception's
 * Overview to its Logs, which reads the exception again.
 */
export interface NamedRecord {
  recordId: string;
  recordName: string;
}

/*
 * In the page: tells the layout, which hands its setter to the page inside
 * (<Outlet context={setNamed} />). Drawn elsewhere, there is nobody to tell.
 */
export function useNameRecordInLayout(record: {
  recordId: string | undefined;
  recordName: string | null;
}): void {
  const { recordId, recordName } = record;
  const tellLayout: unknown = useOutletContext();

  useEffect(() => {
    if (typeof tellLayout === "function" && recordId && recordName) {
      const named: NamedRecord = { recordId, recordName };
      tellLayout(named);
    }
  }, [tellLayout, recordId, recordName]);
}
