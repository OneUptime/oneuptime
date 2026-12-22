import { NodeDataProp } from "../../../Types/Workflow/Component";
import React from "react";

/**
 * Canvas-level actions provided to node cards and edges without storing
 * callbacks on persisted node or edge objects.
 */
export interface WorkflowCanvasActions {
  onConfigureNode: (data: NodeDataProp) => void;
  onDuplicateNode: (componentId: string) => void;
  onDeleteNode: (componentId: string) => void;
  onRunStep?: ((data: NodeDataProp) => void) | undefined;
  runStepDisabledReason?: string | undefined;
  onSpliceEdge?: ((edgeId: string) => void) | undefined;
}

export const WorkflowCanvasActionsContext: React.Context<WorkflowCanvasActions | null> =
  React.createContext<WorkflowCanvasActions | null>(null);
