import AppQueueService from "../../../../Services/Queue/AppQueueService";

export default class WorkerQueueService {
  /*
   * Combined queue BACKLOG (waiting + delayed) across exactly the queues
   * this process takes jobs from: the App's own count
   * (AppQueueService.getQueueBacklogSize, #12914), so /worker/metrics/
   * queue-size and /metrics/queue-size never disagree. Feeds the KEDA
   * metrics-api scaler, so it must not count active jobs — see
   * Queue.getQueueBacklogSize.
   */
  public static async getQueueBacklogSize(): Promise<number> {
    return AppQueueService.getQueueBacklogSize();
  }
}
