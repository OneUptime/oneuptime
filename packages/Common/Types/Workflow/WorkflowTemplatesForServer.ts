import { JSONObject } from "../JSON";
import {
  WorkflowTemplate,
  WorkflowTemplateOAuth2Variable,
  WorkflowTemplateVariable,
  WorkflowTemplateWhoToPage,
  buildGraphForTemplate,
  getWorkflowTemplates,
} from "./Templates";

/*
 * THE WORKFLOW TEMPLATES, AS THE SERVER'S TESTS READ THEM.
 *
 * The server's tests run the templates the Dashboard ships, so that a
 * template keeps working on the server that runs it. They read a copy:
 *
 *   node Scripts/RustCodegen/GenerateWorkflowTemplateGraphs.js
 *
 * writes rust/crates/ou-workflow/tests/fixtures/workflow_templates.json.gz
 * from this module, and Tests/Types/Workflow/WorkflowTemplatesForServer.test.ts
 * fails while the copy is not what this module gives. Run it after changing
 * a template.
 */

export interface WorkflowTemplateForServer {
  id: string;
  // What the create wizard asks for.
  variables: Array<WorkflowTemplateVariable>;
  oauth2Variables: Array<WorkflowTemplateOAuth2Variable>;
  whoToPage: Array<WorkflowTemplateWhoToPage>;
  // The graph as it is saved, with ids of its own that never change.
  graph: JSONObject;
}

export type GetWorkflowTemplatesForServerFunction =
  () => Array<WorkflowTemplateForServer>;

export const getWorkflowTemplatesForServer: GetWorkflowTemplatesForServerFunction =
  (): Array<WorkflowTemplateForServer> => {
    return getWorkflowTemplates().map(
      (template: WorkflowTemplate): WorkflowTemplateForServer => {
        let ids: number = 0;
        const graph: JSONObject | null = buildGraphForTemplate(
          template.id,
          (): string => {
            ids += 1;
            return `${template.id}-${ids}`;
          },
        );

        return {
          id: template.id,
          variables: template.variables,
          oauth2Variables: template.oauth2Variables || [],
          whoToPage: template.whoToPage || [],
          graph: graph || {},
        };
      },
    );
  };

export default getWorkflowTemplatesForServer;
