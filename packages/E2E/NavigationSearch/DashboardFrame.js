import React, { useState } from "react";
import { Outlet } from "react-router-dom";
import MasterPage from "Common/UI/Components/MasterPage/MasterPage";
import DashboardHeader from "../../App/FeatureSet/Dashboard/src/Components/Header/Header";
import DashboardNavbar from "../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import { makeProject } from "./HeaderFixture";

/*
 * The Dashboard's frame around a page, as App.tsx draws it: Common's
 * MasterPage with the production header and product bar at the top of the
 * window, which stay there as the page scrolls. MasterPage measures them and
 * says how tall they are (--app-header-height), so what sticks under them
 * sticks here where it does in the product.
 */
export default function DashboardFrame() {
  const [project] = useState(() => {
    return makeProject();
  });

  return (
    <MasterPage
      header={
        <DashboardHeader
          projects={[project]}
          onProjectSelected={() => {}}
          showProjectModal={false}
          onProjectModalClose={() => {}}
          selectedProject={project}
        />
      }
      navBar={<DashboardNavbar show={true} />}
      isLoading={false}
      error=""
      className="flex min-h-screen flex-col"
    >
      <Outlet />
    </MasterPage>
  );
}
