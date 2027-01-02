import TracesSettingsSideMenu from "./SideMenu";
import RulesLeftOutNotice, {
  RuleList,
} from "../../../Components/Telemetry/RulesLeftOut/RulesLeftOutNotice";
import React, { FunctionComponent, ReactElement } from "react";
import { Outlet } from "react-router-dom";

const RULE_LISTS: ReadonlyArray<RuleList> = [
  { table: "TracePipeline", title: "Pipelines" },
  { table: "TraceDropFilter", title: "Drop Filters" },
  { table: "TraceScrubRule", title: "Scrub Rules", holdsTelemetryBack: true },
];

const TracesSettingsLayout: FunctionComponent = (): ReactElement => {
  return (
    <div className="flex flex-col md:flex-row md:gap-4 lg:gap-5">
      <TracesSettingsSideMenu />
      <div className="space-y-6 flex-1 min-w-0">
        <RulesLeftOutNotice lists={RULE_LISTS} />
        <Outlet />
      </div>
    </div>
  );
};

export default TracesSettingsLayout;
