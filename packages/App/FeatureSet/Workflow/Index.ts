import ComponentCodeAPI from "./API/ComponentCode";
import HuntressLegacyWebhookAPI from "./API/HuntressLegacyWebhook";
import ManualAPI from "./API/Manual";
import RunStepAPI from "./API/RunStep";
import ModelSchemaAPI from "./API/ModelSchema";
import RunRecordsAPI from "./API/RunRecords";
import StepSamplesAPI from "./API/StepSamples";
import WorkflowAPI from "./API/Workflow";
import RunWorkflowJob from "./Services/RunWorkflowJob";
import QueueWorkflow from "./Services/QueueWorkflow";
import WorkflowScheduleReconciler from "./Services/WorkflowScheduleReconciler";
import { getRunPropsFromJobData } from "./Utils/WorkflowRunJob";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowService from "Common/Server/Services/WorkflowService";
import UnifiedApprovalService from "Common/Server/Utils/Approval/UnifiedApprovalService";
import WorkflowApprovalAdapter from "Common/Server/Utils/Approval/WorkflowApprovalAdapter";
import WorkflowApprovalStore from "Common/Server/Utils/Approval/WorkflowApprovalStore";
import FormWorkflowTrigger from "Common/Server/Utils/Form/FormWorkflowTrigger";
import { UnifiedApprovalStatus } from "Common/Types/Approval/UnifiedApproval";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";
import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import {
  DisableQueueWorkers,
  WorkflowTimeoutInMs,
  parseIntEnvVar,
} from "Common/Server/EnvironmentConfig";

const APP_NAME: string = "workflow";

const WORKFLOW_CONCURRENCY: number = parseIntEnvVar(
  "WORKFLOW_CONCURRENCY",
  100,
);

const WorkflowFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    try {
      const app: ExpressApplication = Express.getExpressApp();

      app.use(`/${APP_NAME}/manual`, new ManualAPI().router);
      app.use(`/${APP_NAME}`, new RunStepAPI().router);

      app.use(`/${APP_NAME}`, new ModelSchemaAPI().router);

      // What each step held the last times it ran, for the value picker.
      app.use(`/${APP_NAME}`, new StepSamplesAPI().router);

      /*
       * The records Run Workflow can run a record trigger with, looked up by
       * number, name or ID.
       */
      app.use(`/${APP_NAME}`, new RunRecordsAPI().router);

      app.use(`/${APP_NAME}`, new WorkflowAPI().router);

      /*
       * There is no /workflow/docs route any more. Each step's "How to use"
       * help is built in the dashboard from the step itself
       * (Common/Types/Workflow/Documentation), so there are no Markdown files
       * left to serve.
       */

      const componentCodeAPI: ComponentCodeAPI = new ComponentCodeAPI();
      componentCodeAPI.init();

      app.use(`/${APP_NAME}`, componentCodeAPI.router);

      /*
       * Wire human-in-the-loop workflow approvals into UnifiedApprovalService
       * and wake suspended workflow runs immediately when a decision is made.
       */
      UnifiedApprovalService.registerAdapter(new WorkflowApprovalAdapter());
      WorkflowApprovalStore.registerResumer(
        async (data: {
          projectId: ObjectID;
          workflowId: ObjectID;
          workflowLogId: ObjectID;
          approvalId: string;
          status: UnifiedApprovalStatus;
        }): Promise<void> => {
          await QueueWorkflow.addResumeJobToQueue({
            workflowId: data.workflowId,
            workflowLogId: data.workflowLogId,
            delayInMs: 0,
            jobIdDiscriminator: `approval-${data.status.toLowerCase()}-${Date.now()}`,
          });
        },
      );

      /*
       * Allows Forms (FormService.submitPublicForm) to trigger a project
       * workflow when a form submission completes.
       */
      FormWorkflowTrigger.registerTrigger(
        async (data: {
          projectId: ObjectID;
          workflowId: ObjectID;
          payload: JSONObject;
        }): Promise<void> => {
          const workflow: Workflow | null = await WorkflowService.findOneBy({
            query: {
              _id: data.workflowId,
              projectId: data.projectId,
              isEnabled: true,
              isArchived: false,
            },
            select: {
              _id: true,
            },
            props: {
              isRoot: true,
            },
          });

          if (!workflow) {
            return;
          }

          await QueueWorkflow.addWorkflowToQueue({
            workflowId: data.workflowId,
            returnValues: data.payload,
          });
        },
      );

      /*
       * The address Huntress connections had, before Huntress became a
       * workflow trigger: POST /api/huntress/webhook/<key> still starts the
       * workflow each connection became (API/HuntressLegacyWebhook).
       */
      app.use("/api", new HuntressLegacyWebhookAPI().router);

      /*
       * Job process. Skipped in the "api" role (DISABLE_QUEUE_WORKERS=true) —
       * the dedicated worker deployment drains the Workflow queue.
       */
      if (DisableQueueWorkers) {
        logger.info(
          "DISABLE_QUEUE_WORKERS=true — Workflow queue consumer not registered (api role).",
          { service: "workflow" },
        );
      } else {
        const effectiveTimeoutMs: number = WorkflowTimeoutInMs || 120_000;
        QueueWorker.getWorker(
          QueueName.Workflow,
          async (job: QueueJob) => {
            /*
             * What QueueWorkflow wrote (Utils/WorkflowRunJob), run; and the
             * values kept for it in Valkey deleted once it has run (#12155).
             */
            await RunWorkflowJob.run(
              getRunPropsFromJobData(
                (job.data as JSONObject) || {},
                effectiveTimeoutMs,
              ),
            );
          },
          {
            concurrency: WORKFLOW_CONCURRENCY,
            lockDuration: effectiveTimeoutMs + 30_000,
          },
        );

        /*
         * A process that works the queue also keeps its schedules in step
         * with the Workflow rows - one such process at a time, and only
         * when it is due (WorkflowScheduleReconciler). One that leaves the
         * queue to others (WORKER_QUEUES, #12914) built no worker for it,
         * and does not.
         */
        if (WorkerQueues.isWorkedHere(QueueName.Workflow)) {
          WorkflowScheduleReconciler.start();
        }
      }
    } catch (err) {
      logger.error("App Init Failed:", { service: "workflow" });
      logger.error(err, { service: "workflow" });
      throw err;
    }
  },
};

export default WorkflowFeatureSet;
