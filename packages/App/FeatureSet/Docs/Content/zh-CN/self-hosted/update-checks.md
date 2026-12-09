# 更新与安全检查

自托管的 OneUptime 每天会向 GitHub 询问一次：是否有更新的版本发布，以及 OneUptime 发布的某条安全公告是否影响你正在运行的版本。一旦有公告影响你的版本，系统就会请你的主管理员升级。本页说明该检查会发送什么、你会看到什么，以及如何关闭它。

:::cards
- [检查会发送什么](#检查会发送什么): 三个公开的问题，不涉及你的安装的任何信息。
- [你会看到什么](#你会看到什么): 页脚、管理员仪表板，以及每条公告一封邮件。
- [关闭检查](#关闭检查): 适用于无法访问互联网的网络，或想改用镜像时。
:::

## 检查会发送什么

worker 会在不带令牌的情况下，向 GitHub 的 API（`api.github.com`）发送以下请求：

| 请求 | 询问的内容 |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | 最新的 OneUptime 版本是哪个 |
| `GET /repos/OneUptime/oneuptime/releases` | 仅在有更新的版本发布时询问，并且每个最新版本只询问一次：比你运行的版本更新的那些版本，以及每个版本的发布说明列出的破坏性变更 |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | OneUptime 发布了哪些安全公告、每条公告影响哪些版本，以及修复它的版本 |

这些请求中没有任何关于你的安装的信息：没有你运行的版本，没有它的地址，也没有任何关于你的用户、项目或监控数据的内容。与对待任何请求一样，GitHub 会看到你服务器的公网 IP 地址，以及一个注明 OneUptime 的 `User-Agent`。某条公告是否影响你的版本，是在你的服务器上判断的，也不会有任何浏览器调用 GitHub。

GitHub 按从新到旧的顺序列出版本，每页 100 个，检查会一直读取列表，直到读到你运行的版本为止，最多读取 1,000 个版本。你的版本与最新版本之间有哪些版本、它们的发布说明列出了什么，同样是在你的服务器上判断的。

在稳定通道上（Docker Compose 使用 `APP_TAG=stable`，Kubernetes 使用 `updateCheck.channel: stable`），检查每次都会改为从版本列表中找出最新版本：即发布说明表明它是稳定版本的最新版本。关于各个通道，请参阅[升级](/docs/installation/upgrading)。

检查会在 worker 启动时运行，之后每天运行一次。它最多每 12 小时向 GitHub 询问一次；请求失败后，最多每小时询问一次。

## 你会看到什么

只有主管理员会收到通知。只有他们能够升级，而告诉其他任何人这台服务器运行着存在已知安全问题的版本，就等于指出了一台未打补丁的服务器。

- 有更新的版本时，Dashboard 和管理员仪表板的页脚会出现 **有可用更新**。它会打开升级指南。
  - 当你运行的版本与更新版本之间的发布版本列出了破坏性变更时，徽标的提示会说明有多少个，版本标签会按各自发布说明中的标题逐一列出它们，最新的发布版本在前。次要版本也会带有破坏性变更，每个标题都会说明该怎么做。
  - 管理员仪表板中的 OneUptime 健康状况会指出更新的版本以及这些破坏性变更。只要存在破坏性变更、有公告影响你的版本、无法判断中间有哪些版本，或者更新的版本已发布超过 30 天，它都会发出警告。否则它只会记下该版本，而不发出警告。
  - 在稳定通道上，更新的版本是最新的稳定版本。徽标的提示会说明该安装跟随稳定通道，无论是否有更新的版本，版本标签也会说明这一点。
- 如果某条已发布的安全公告影响你正在运行的版本，那里会改为出现红色的 **安全更新**。
- 随后，管理员仪表板的首页会列出每条公告：它的严重程度、它影响的版本、修复它的版本，以及它在 GitHub 上的链接。首页还会说明检查上次读取公告的时间，以及最近一次检查失败的原因（如果失败了）。
- 你的主管理员和管理员通知电子邮件（管理员仪表板中的 **设置** > **电子邮件**）会就每条影响你的版本的公告收到一封邮件，并且绝不会收到第二封。

一旦你运行的版本不受任何公告影响，这一切就会消失。如何升级，请参阅[升级](/docs/installation/upgrading)。

## 关闭检查

在无法访问互联网的网络中，或者你的服务器不应联系 GitHub 时，请关闭该检查。这样就不会显示任何内容，也不会发送任何邮件。

:::tabs
@tab Kubernetes
```yaml
updateCheck:
  disabled: true
```
@tab Docker Compose
```bash
DISABLE_UPDATE_CHECK=true
```
在 `config.env` 中设置它，然后运行 `npm start`。
:::

如果要改为对照你网络内部的镜像进行检查，请把检查指向该镜像。镜像的响应必须与 GitHub 的格式一致。

| Helm 值 | Docker Compose 设置 | 默认值 |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

检查会在最新版本的地址去掉 `/latest` 后读取版本列表。地址不以 `/releases/latest` 结尾的镜像没有可读取的列表：这时没有任何地方会指出中间的破坏性变更，而 OneUptime 健康状况会对每个更新的版本发出警告，因为它无法判断哪些是例行版本。

在稳定通道上，检查会在该列表中找出最新的稳定版本：没有列表的镜像无法提供稳定版本，管理员仪表板会说明这个回复不是来自 GitHub。

## 无法访问 GitHub 时

在无法访问互联网的网络中，请求失败是意料之中的，并不是错误。Worker 会以 debug 级别记录它，保留上次读取到的内容，并在稍后重试。管理员仪表板会显示上次读取公告的时间，以及最近一次检查失败的原因：GitHub 的速率限制、没有通往 GitHub 的路由、超时，或收到的不是 GitHub 的响应。

## 后续步骤

:::cards
- [升级](/docs/installation/upgrading): 升级到更新的版本，一次一个主要版本。
- [架构](/docs/self-hosted/architecture): 自托管的 OneUptime 建立的每一个连接。
- [位于 VPN 或防火墙之后](/docs/self-hosted/behind-a-firewall): 从外部到达你的服务器的内容。
:::
