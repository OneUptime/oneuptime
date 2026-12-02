import ComponentProps from "../Pages/PageComponentProps";
import ExceptionsLayout from "../Pages/Exceptions/Layout";
import ExceptionViewLayout from "../Pages/Exceptions/View/Layout";
import ExceptionsAILayout from "../Pages/Exceptions/AI/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, { ExceptionsRoutePath, RouteUtil } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import ExceptionsOverview from "../Pages/Exceptions/Overview";
import ExceptionsUnresolved from "../Pages/Exceptions/Unresolved";
import ExceptionsResolved from "../Pages/Exceptions/Resolved";
import ExceptionsArchived from "../Pages/Exceptions/Archived";
import ExceptionsDocumentationPage from "../Pages/Exceptions/Documentation";
import ExceptionsSourceMapsSettingsPage from "../Pages/Exceptions/Settings/SourceMaps";
import ExceptionView from "../Pages/Exceptions/View/Index";
import ExceptionDetailSection from "../Components/Exceptions/ExceptionDetailSection";
import ExceptionsAIInsightsPage from "../Pages/Exceptions/AI/Insights";
import ExceptionsAIInsightViewPage from "../Pages/Exceptions/AI/InsightView";
import ExceptionsAILogsPage from "../Pages/Exceptions/AI/Logs";
import ExceptionsAISettingsPage from "../Pages/Exceptions/AI/Settings";

const ExceptionsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/" element={<ExceptionsLayout {...props} />}>
        <PageRoute
          index
          element={
            <ExceptionsUnresolved
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS] as Route}
            />
          }
        />

        <PageRoute
          path={ExceptionsRoutePath[PageMap.EXCEPTIONS_OVERVIEW] || ""}
          element={
            <ExceptionsOverview
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_OVERVIEW] as Route}
            />
          }
        />

        <PageRoute
          path={ExceptionsRoutePath[PageMap.EXCEPTIONS_UNRESOLVED] || ""}
          element={
            <ExceptionsUnresolved
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_UNRESOLVED] as Route}
            />
          }
        />

        <PageRoute
          path={ExceptionsRoutePath[PageMap.EXCEPTIONS_RESOLVED] || ""}
          element={
            <ExceptionsResolved
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_RESOLVED] as Route}
            />
          }
        />

        <PageRoute
          path={ExceptionsRoutePath[PageMap.EXCEPTIONS_ARCHIVED] || ""}
          element={
            <ExceptionsArchived
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_ARCHIVED] as Route}
            />
          }
        />
        <PageRoute
          path={ExceptionsRoutePath[PageMap.EXCEPTIONS_DOCUMENTATION] || ""}
          element={
            <ExceptionsDocumentationPage
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_DOCUMENTATION] as Route}
            />
          }
        />
        <PageRoute
          path={
            ExceptionsRoutePath[PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS] || ""
          }
          element={
            <ExceptionsSourceMapsSettingsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS] as Route
              }
            />
          }
        />

        {/* The AI section: what OneUptime found, what it did, its settings. */}
        <PageRoute element={<ExceptionsAILayout />}>
          <PageRoute
            path={ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_INSIGHTS] || ""}
            element={
              <ExceptionsAIInsightsPage
                {...props}
                pageRoute={RouteMap[PageMap.EXCEPTIONS_AI_INSIGHTS] as Route}
              />
            }
          />
          <PageRoute
            path={ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_INSIGHT_VIEW] || ""}
            element={
              <ExceptionsAIInsightViewPage
                {...props}
                pageRoute={
                  RouteMap[PageMap.EXCEPTIONS_AI_INSIGHT_VIEW] as Route
                }
              />
            }
          />
          <PageRoute
            path={ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_LOGS] || ""}
            element={
              <ExceptionsAILogsPage
                {...props}
                pageRoute={RouteMap[PageMap.EXCEPTIONS_AI_LOGS] as Route}
              />
            }
          />
          <PageRoute
            path={ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_SETTINGS] || ""}
            element={
              <ExceptionsAISettingsPage
                {...props}
                pageRoute={RouteMap[PageMap.EXCEPTIONS_AI_SETTINGS] as Route}
              />
            }
          />
        </PageRoute>
      </PageRoute>

      {/* Exception View - separate from main layout */}
      <PageRoute
        path={ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW] || ""}
        element={<ExceptionViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW] as Route}
              section={ExceptionDetailSection.Overview}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.EXCEPTIONS_VIEW_STACK_TRACE,
          )}
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW_STACK_TRACE] as Route}
              section={ExceptionDetailSection.StackTrace}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.EXCEPTIONS_VIEW_OCCURRENCES,
          )}
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW_OCCURRENCES] as Route}
              section={ExceptionDetailSection.Occurrences}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.EXCEPTIONS_VIEW_CONTEXT)}
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW_CONTEXT] as Route}
              section={ExceptionDetailSection.Context}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.EXCEPTIONS_VIEW_LOGS)}
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW_LOGS] as Route}
              section={ExceptionDetailSection.Logs}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.EXCEPTIONS_VIEW_AI_ASSISTANCE,
          )}
          element={
            <ExceptionView
              {...props}
              pageRoute={
                RouteMap[PageMap.EXCEPTIONS_VIEW_AI_ASSISTANCE] as Route
              }
              section={ExceptionDetailSection.AIAssistance}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.EXCEPTIONS_VIEW_SETTINGS)}
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW_SETTINGS] as Route}
              section={ExceptionDetailSection.Settings}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.EXCEPTIONS_VIEW_AUDIT_LOGS)}
          element={
            <ExceptionView
              {...props}
              pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW_AUDIT_LOGS] as Route}
              section={ExceptionDetailSection.AuditLogs}
            />
          }
        />
      </PageRoute>
    </Routes>
  );
};

export default ExceptionsRoutes;
