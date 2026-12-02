# Cron 任务监控

Cron 任务监控用于监视计划任务。您告诉 OneUptime 任务应在何时运行，任务则将每次运行上报到监控的 URL。当运行遗漏、失败或耗时过长时，OneUptime 会创建事件，并在下一次运行顺利完成后将其解决。

它基于[入站请求监控](/docs/monitor/incoming-request-monitor)：使用相同的密钥和相同的 `/heartbeat` URL，并增加了计划、运行时长和失败检测。

## 创建 Cron 任务监控

前往**监视器**并点击**创建监视器**。在**监视器类型**下选择**Cron 任务**，输入**名称**，然后设置**计划**：一个包含五个字段的 cron 表达式，例如 `0 2 * * *` 表示每天 02:00。监控页面会显示需要调用的 URL。

在**更多字段**下还可以设置：

- **时区**: 解读计划所用的时区。默认为 UTC。
- **宽限期（分钟）**: 计划时间之后，运行在被视为遗漏之前仍可上报的时间。
- **最长运行时间（分钟）**: 一次运行从开始 ping 到结束允许的最长时间。留空表示不限制。

## Ping URL

您的监控有三个由其密钥构成的 URL：

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

如果是自行托管，请将 `https://oneuptime.com` 替换为您的 OneUptime 实例 URL。发送 **GET** 或 **POST** 请求。

- **start** 标记一次运行的开始。它是可选的，但没有它，OneUptime 无法得知一次运行用了多长时间。
- **success** 标记一次顺利结束的运行。对 `/heartbeat/YOUR_SECRET_KEY` 的普通请求含义相同。
- **fail** 标记一次失败结束的运行。

在其中任何一个后加上 `?exitCode=N`，即可上报任务的退出码。无论调用的是哪个 URL，非零退出码都视为失败。您作为正文发送的内容会保存为该次运行的日志，并显示在监控的日志中。

如果新的运行在另一次运行尚未结束时开始，则以最新的开始为准。没有开始 ping 的成功 ping 视为时长未知的运行。

## 上报一次运行

包装您的任务，使其在运行前后各上报一次：

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

若要将任务输出的末尾部分连同结果一起发送：

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## 哪些情况算作失败

- **遗漏的运行**：计划时间已超过宽限期，且任务此后没有任何上报。监控创建之前的时间不计入。当一次运行仍在进行且设置了最长持续时间时，不会算作遗漏：卡住的运行会改为报告为运行过长。
- **失败的运行**：最近一次运行以失败 ping 或非零退出码结束。
- **运行过久**：正在进行的运行或最近一次运行超过了最长运行时间。

监控每分钟检查一次计划，因此遗漏或超时的运行会在大约一分钟内被发现。

## 条件

新的 Cron 任务监控默认带有两个条件。当下列任一检查为真时，监控变为**离线**并创建事件：**Cron 任务运行遗漏**、**Cron 任务运行失败**、**Cron 任务运行过久**。当三者都为假时，监控恢复为**在线**，事件自动解决。

您可以像编辑其他条件一样编辑这些条件：例如，删除**Cron 任务运行过久**以忽略较慢的运行，或为任务发送的日志添加**JavaScript 表达式**筛选。

> [!NOTE]
> URL 中的密钥就是凭据。任何知道它的人都可以为该监控上报运行，因此请将其视为机密。若要更换，请在监控的**设置**页面使用**重置传入请求密钥**，然后更新任务。
