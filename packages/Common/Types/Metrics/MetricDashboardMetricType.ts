enum MetricDashboardMetricType {
  // HTTP metrics
  HttpRequestDuration = "http.server.request.duration",
  HttpResponseSize = "http.server.response.body.size",
  HttpRequestSize = "http.server.request.body.size",
  HttpActiveRequests = "http.server.active_requests",

  // System metrics
  SystemCpuUtilization = "system.cpu.utilization",
  SystemMemoryUsage = "system.memory.usage",
  SystemDiskIo = "system.disk.io",
  SystemNetworkIo = "system.network.io",

  // Runtime metrics
  ProcessCpuUtilization = "process.cpu.utilization",
  ProcessMemoryUsage = "jvm.memory.used",
  GcDuration = "jvm.gc.duration",
  ThreadCount = "jvm.thread.count",

  // Custom application metrics
  CustomCounter = "custom.counter",
  CustomGauge = "custom.gauge",
  CustomHistogram = "custom.histogram",
}

export default MetricDashboardMetricType;
