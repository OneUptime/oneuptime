# 流式传输 CloudWatch 指标和日志

已连接的 AWS 账户可以通过 Amazon Data Firehose 将其 CloudWatch 指标和日志流式传输到 OneUptime。这样，指标会在 CloudWatch 拿到后几分钟内到达，而不必等连接的下一次读取；CloudWatch Logs 会作为 OneUptime 日志到达，每条都归入它所涉及的资源。只需在 AWS CloudShell 中运行一条命令即可完成设置，无需运行任何程序。

:::cards
- [工作原理](#工作原理): 每个区域中的指标流和日志订阅，由 Firehose 投递。
- [设置流式传输](#设置流式传输): 选择要流式传输的内容，创建流密钥并运行一条命令。
- [到达的内容](#到达的内容): 指标落在其度量的资源上，日志落在其来源的资源上。
- [堆栈创建的内容](#堆栈创建的内容): 命令在你的账户中创建的每个资源和每项权限。
- [停止流式传输](#停止流式传输): 先停用密钥，再删除堆栈。
:::

## 工作原理

```mermaid title="从 CloudWatch 到 OneUptime"
flowchart TB
    metrics["CloudWatch 指标"] --> stream["指标流"]
    logs["CloudWatch Logs"] --> filters["订阅筛选器"]
    stream --> firehose["Amazon Data Firehose"]
    filters --> firehose
    firehose -->|"HTTPS，<br/>附带流密钥"| ou["OneUptime"]
    firehose -.->|"未能投递<br/>的内容"| bucket["S3 存储桶"]
```

- **每个区域一个堆栈。** 命令会在你要流式传输的每个区域部署一个 CloudFormation 堆栈。堆栈中的指标流和日志订阅筛选器把所有内容交给两个 Firehose 流，再由 Firehose 通过 HTTPS 投递到 OneUptime。
- **流密钥表明数据属于谁。** Firehose 每次投递都会发送连接的流密钥。密钥指明连接，进而指明项目：投递中的任何内容都不能决定它被写到哪里。OneUptime 只保存密钥的 SHA-256。
- **读取把已流式传输的指标交给流。** 当某个流在投递某个区域的一个命名空间时，连接的读取就不再读取或写入该命名空间中流的堆栈所包含的每个关键指标，因此 CloudWatch 不再对读取流已发送的内容收费，也不会有数据点被计算两次。资源的健康状况和标题磁贴也根据流来判断：每个值都是读取对流的五个 1 分钟值所用的同一统计，因此与读取得到的值相同。当某个区域的流 10 分钟内没有投递任何内容时，读取会重新从 CloudWatch 读取这些指标，并在连接的最近一次读取中说明。流留给读取的关键指标仍由读取写入，例如 S3 存储桶的每日大小，以及在它们之前创建的堆栈中没有的指标。读取仍会继续发现资源及其健康状况和变更，并在 15 分钟没有投递后重新接管该命名空间。
- **OneUptime 无法接收时也不会丢失任何内容。** Firehose 会在最长一小时内重新发送被拒绝的批次，之后将其在堆栈的 S3 存储桶中保留 30 天。

## 开始之前

- **一个已连接的 AWS 账户。** 先在 **云 → 连接** 中连接它：请参阅[连接云账户](/docs/telemetry/cloud-accounts)。
- **项目所有者、项目管理员或云管理员。** 只有他们可以创建流密钥并停止流式传输。
- **该账户中的 AWS CloudShell**，以可以创建 CloudFormation 堆栈和 IAM 角色的用户身份登录。
- **自托管 OneUptime 需要一个 HTTPS 地址。** Firehose 只投递到端口 443 上的 `https://` 地址，需要 AWS 信任的证书，并且该地址必须能从 AWS 访问。

## 设置流式传输

:::steps
### 打开流式传输对话框

进入 **云 → 连接**，在 AWS 账户所在行选择 **流式传输指标和日志**。

### 选择要流式传输的内容

**指标** 每分钟流式传输每个资源的每个关键指标：也就是 OneUptime 绘制图表并评估每个资源所依据的指标。**指标和日志** 会加上 CloudWatch Logs，**日志** 则只流式传输 CloudWatch Logs。

对于日志，请在 **日志组** 中每行填写一个，可以是旁边 **区域** 中的名称，也可以是位于其自身区域的 ARN；或者选择 **账户的所有日志组，包括新建的**。一条命令最多按名称订阅 50 个日志组，最多覆盖 10 个区域。

AWS 每个区域只允许一个账户级日志订阅，每个日志组最多两个订阅筛选器。命令在部署任何内容之前会检查这两点：如果另一个工具（例如 SIEM）已占用某个区域的账户级订阅，或者你指定的日志组不存在或已有两个订阅筛选器，它会说明是哪一个，并且不设置任何内容。

### 创建流密钥

选择 **创建流密钥**。密钥只在命令中显示这一次：OneUptime 只保存它的 SHA-256。

### 在 AWS CloudShell 中运行命令

复制命令，在 AWS CloudShell 中运行并等待它完成。命令会把模板写入 `oneuptime-stream.json`，并把密钥作为不会再次显示的参数，在每个区域中部署它。

### 等待首次投递

对话框每隔几秒询问一次到达了什么。命令完成后几分钟内 Firehose 就会投递；随后对话框会说明什么内容从哪里到达，连接所在行会显示 **流式传输中**。
:::

**更多字段** 中包含其余设置：

| 字段 | 作用 |
| --- | --- |
| **所有指标，而不仅是关键指标** | 流式传输 CloudWatch 中该账户的所有指标，包括你的自定义指标。AWS 按流发送的每次指标更新计费，因此费用可能高出许多倍 |
| **区域** | 从哪里流式传输：初始为连接找到资源的区域。留空时，命令会从 AWS CloudShell 自身所在的区域流式传输。最多 30 个 |
| **组织的所有账户** | 对于读取 AWS Organization 的连接：在其管理账户中运行的命令，还会通过 StackSet 在每个成员账户以及之后加入的账户中创建相同的堆栈。要么所有日志组，要么不包含日志组：指定名称的日志组只属于一个账户 |
| **用其他方式设置** | 指标和日志的端点以及密钥，用于通过 Terraform 或控制台设置流 |

**下载模板** 会保存命令所部署的模板，方便你用自己的方式部署。

## 到达的内容

| 内容 | 落在哪里 |
| --- | --- |
| 指标 | 落在其度量的云资源上，名称和属性与连接的读取所赋予的相同 |
| 日志 | 落在日志浏览器中，归于连接的遥测服务之下，并以账户、区域和日志组作为属性 |
| AWS 以资源命名的日志组中的日志 | 也会落在该资源上：该资源在云中的页面会多出一个 **日志** 选项卡 |
| App Runner 服务、Elastic Beanstalk 环境或 ECS 任务或集群的日志 | 也会落在 应用平台 中其所在的环境上：显示在该环境的 **日志** 选项卡中 |

当 AWS 以某个资源为日志组命名时，该日志组会归入这个资源：

| 日志组 | 资源类型 |
| --- | --- |
| `/aws/lambda/<function>` | `AWS::Lambda::Function` |
| `/aws/rds/instance/<instance>/<log>` | `AWS::RDS::DBInstance` |
| `/aws/rds/cluster/<cluster>/<log>` | `AWS::RDS::DBCluster` |
| `/aws/docdb/<cluster>/<log>` | `AWS::DocDB::DBCluster` |
| `/aws/neptune/<cluster>/<log>` | `AWS::Neptune::DBCluster` |
| `/aws/redshift/cluster/<cluster>/<log>` | `AWS::Redshift::Cluster` |
| `/aws/OpenSearchService/domains/<domain>/<log>` | `AWS::OpenSearchService::Domain` |
| `/aws/aes/domains/<domain>/<log>` | `AWS::OpenSearchService::Domain` |
| `/aws/apprunner/<service>/<service-id>/<log>` | `AWS::AppRunner::Service` |
| `/aws/elasticbeanstalk/<environment>/<log>` | `AWS::ElasticBeanstalk::Environment` |
| `/aws/ecs/containerinsights/<cluster>/performance` | `AWS::ECS::Cluster` |
| `/aws/vendedlogs/states/<state-machine>-Logs` | `AWS::StepFunctions::StateMachine` |

每条日志都以 `cloud.resource_id` 携带资源的 ID，Lambda 函数的日志还携带 `faas.name`，因此它们也会显示在 Serverless 中的该函数上。其他名称的日志组同样会被流式传输，归于其账户和区域之下。日志的严重性就是其消息中按 Lambda、PostgreSQL 或 MySQL 的写法注明的严重性。

App Runner 服务、Elastic Beanstalk 环境和 ECS 集群的日志还携带 `cloud.platform`，ECS 任务的日志也是如此：它们来自 ECS 控制台命名为 `/ecs/<task-definition-family>` 的日志组，并携带 `aws.ecs.task.family`。加上账户和区域，这些日志就会落在 应用平台 中它们所在的环境上；如果还没有应用向该环境上报过，环境会随这些日志一起出现。它们不会创建应用：应用由其自身的遥测命名，参见 [云环境](/docs/telemetry/cloud-environments)。

## 堆栈创建的内容

堆栈名为 `OneUptimeStream-` 加上连接 ID 的前 8 个字符。它不会给予 OneUptime 任何访问你账户的权限：数据只会向外流出。

| 资源 | 允许做什么 |
| --- | --- |
| 一个 OpenTelemetry 1.0 格式的 CloudWatch 指标流 | 只能把记录写入指标的 Firehose 流 |
| 日志订阅筛选器，或一个针对所有日志组的账户级订阅策略 | 只能把记录写入日志的 Firehose 流 |
| 两个 Firehose 流，`OneUptime-<suffix>-metrics` 和 `OneUptime-<suffix>-logs` | 以 GZIP、1 MiB 或 60 秒的缓冲区以及一小时的重试投递到 OneUptime，并把未能投递的内容写入存储桶 |
| 一个存放未能投递内容的 S3 存储桶 | 阻止公共访问、加密、30 天后清空，删除堆栈时保留 |
| 一个日志组 `/aws/kinesisfirehose/OneUptime-<suffix>` | 存放 Firehose 自身的投递错误，且从不被流式传输 |
| 三个 IAM 角色 | 每个角色只信任此账户的一个 AWS 服务，并且只允许上面各行所说的操作 |

AWS 按指标流发送的每次指标更新计费，并按 Firehose 投递的数据量计费。请只流式传输你需要的指标和日志组。

## 停止流式传输

:::steps
### 停用密钥

在 **云 → 连接** 中该账户所在行，选择 **停止流式传输**。连接的所有流密钥会立即失效，OneUptime 会拒绝流投递的内容，连接会重新按计划读取所有指标。流已投递的内容会保留。

### 删除堆栈

在删除其堆栈之前，这些流会保留在 AWS 中并由 AWS 计费。对话框会显示针对流传送来源区域及连接找到资源的区域的命令：

```bash
for REGION in us-east-1 eu-west-1; do
  aws cloudformation delete-stack --region "$REGION" --stack-name OneUptimeStream-6f1c3a2e
done
```

对于读取 AWS Organization 的连接，请在管理账户中运行对话框中的命令：如果流式传输过整个组织，它还会删除每个成员账户的堆栈和 StackSet。
:::

要更改堆栈流式传输的内容，请再次打开 **流式传输指标和日志**，选择 **创建新密钥** 并运行新的命令。被替换的密钥在 24 小时内仍然有效，因此堆栈更新期间不会有投递被拒绝。同时最多有 3 个被替换的密钥有效。

当账户所在行显示 **更新流** 时，说明它的堆栈创建于 OneUptime 流式传输所有关键指标之前，在更新之前，连接会从 CloudWatch 读取堆栈中没有的关键指标，因此不会缺少任何指标。选择它后，对话框会显示一条无需新密钥、就地更新每个堆栈的命令。它会从 CloudFormation 读回堆栈自己的模板，为其指标流设置当前的关键指标筛选器，为其指标 Firehose 流设置模板的通用属性，并用现有的密钥部署，因此堆栈会保留其日志组。它需要 `jq`，AWS CloudShell 中已经有了。对于读取 AWS Organization 的连接，请在管理账户中运行它：它还会更新 StackSet，从而更新每个成员账户的堆栈。AWS 会重启筛选器发生变化的指标流，并且只发送之后的数据点。

## 用其他方式设置

为每个 Firehose 流设置使用这些值的 HTTP 端点目标，并将指标流的输出格式设为 OpenTelemetry 1.0：

| 设置 | 值 |
| --- | --- |
| 指标端点 | `https://oneuptime.com/telemetry/aws-firehose/v1/metrics` |
| 日志端点 | `https://oneuptime.com/telemetry/aws-firehose/v1/logs` |
| 访问密钥 | 流密钥，以 `X-Amz-Firehose-Access-Key` 发送 |
| 内容编码 | `GZIP` |
| 缓冲区 | 1 MiB 或 60 秒 |
| 重试时长 | 3600 秒，并配一个存放未能投递内容的 S3 存储桶 |
| 通用属性 | 在指标 Firehose 流上，将 `oneuptime-stream-template` 设为 `3`，将 `oneuptime-stream-metrics` 设为 `key`（流式传输所有指标的流设为 `all`）。仅当指标流的筛选器与模板的相同时才设置：从 **下载模板** 复制这些筛选器 |

在自托管的 OneUptime 上，请把 `https://oneuptime.com` 替换为你的 OneUptime 的 HTTPS 地址。指标端点也接受 JSON 格式的指标流。如果没有通用属性，以这种方式设置的指标流会被视为只包含流开始时的那些关键指标，连接会从 CloudWatch 读取其余指标。有了通用属性，它会像对待命令创建的堆栈一样，把模板包含的每个关键指标都交给流。

OneUptime 会按照 Firehose 期望的方式回应每次投递：

| 回应 | 何时 | Firehose 的做法 |
| --- | --- | --- |
| `200` | 投递已被接收，或之前已被接收 | 继续 |
| `400` | 不是 OneUptime 能读取的 Firehose 投递，例如正文不是 Firehose 的 JSON 的投递 | 在最长一小时内重新发送 |
| `401` | 密钥不是该连接的密钥之一 | 在最长一小时内重新发送 |
| `402` | 无法为该项目的遥测计费 | 在最长一小时内重新发送 |
| `403` | 连接已关闭，或项目无法接收遥测 | 在最长一小时内重新发送 |
| `413` | 请求大于 4 MiB、解压后超过 32 MiB，或其记录占用超过 256 MiB 内存 | 保留在存储桶中 |
| `429` | 连接的流在一分钟内发送了超过 600 次投递，或 OneUptime 仍在存储之前发送的遥测数据 | 稍后重新发送 |

## 故障排除

:::details 对话框一直在等待首次投递
检查命令是否在每个区域都已无错误地完成：`aws cloudformation describe-stacks --stack-name OneUptimeStream-6f1c3a2e` 会显示堆栈的状态。指标流只投递 CloudWatch 中已有的指标，因此没有资源的区域什么也不会发送。在自托管的 OneUptime 上，请检查 AWS 能否通过端口 443 上的 HTTPS 访问其地址。
:::

:::details 连接显示流被拒绝
对话框和该行的工具提示会说明原因。密钥错误意味着堆栈正在使用一个已失效的密钥运行：请创建新密钥并重新运行命令。Firehose 会继续发送它保留的内容，密钥正确后就会被接收。
:::

:::details 命令显示 `Nothing was set up`
上面的行说明了原因，每行都附有对应的区域或日志组。如果另一个工具占用了某个区域的账户级日志订阅，请改为指定要流式传输的日志组，或移除该工具的策略。如果某个日志组已有两个订阅筛选器，请移除其中一个，或不包含该组。如果没有这样的日志组，请检查其名称和区域，或提供其 ARN。然后再次运行命令。
:::

:::details Lambda 函数的日志没有显示在其页面上
页面显示的是以函数命名的日志组 `/aws/lambda/<function>` 中的日志。写入其他名称日志组的函数，其日志只会归于其账户和区域之下进行流式传输。
:::

## 后续步骤

:::cards
- [连接云账户](/docs/telemetry/cloud-accounts): 连接读取哪些内容，以及多久读取一次。
- [云资源(IaaS 与 PaaS)](/docs/telemetry/cloud-resources): OneUptime 识别的每种资源类型。
- [日志浏览器](/docs/telemetry/logs-explorer): 搜索和筛选流投递的内容。
:::
