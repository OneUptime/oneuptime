# MCP 服务器

OneUptime MCP 服务器让 AI 助手可以直接操作您的 OneUptime 项目。连接 Claude、Cursor、带 GitHub Copilot 的 VS Code 或任何其他 Model Context Protocol（MCP）客户端，然后让它调查事件、查询日志和追踪、确认警报或设置监视器：它会以您的权限或 API 密钥的权限调用 OneUptime 的工具。

:::cards
- [连接客户端](#连接客户端): 把服务器的地址交给客户端并登录。
- [使用 OneUptime 登录](#使用-oneuptime-登录): 已连接的客户端可以做什么，以及如何断开它。
- [获取 API 密钥](#获取-api-密钥): 适用于无人值守运行的代理。
- [故障排除](#故障排除): 登录、权限和连接问题。
:::

本页介绍连接到 OneUptime 的 AI 助手。如果要反过来让 OneUptime AI 使用其他 MCP 服务器（例如 AWS 或 GitHub 的）的工具，请参阅 [外部 MCP 服务器](/docs/ai/external-mcp-servers)。

## 工作原理

MCP 服务器是每个 OneUptime 实例的一部分，位于与仪表板相同地址的 `/mcp`，使用 streamable HTTP 传输。无需安装任何东西。

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **自托管**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="客户端如何到达您的项目"
flowchart TB
    C["MCP 客户端：<br/>Claude、Cursor、<br/>VS Code"] -->|"HTTP 到 /mcp"| M["OneUptime 的<br/>MCP 服务器"]
    M --> W{"客户端如何<br/>表明身份？"}
    W -->|"已登录"| P["以您的身份，<br/>在您选择的项目中"]
    W -->|"API 密钥"| K["以密钥的身份，<br/>在密钥的项目中"]
    W -->|"两者都没有"| U["仅公共状态页<br/>工具"]
    P --> A["OneUptime 的 API，<br/>恰好使用这些权限"]
    K --> A
```

服务器是无状态的：它不发放会话 ID，每个请求都是独立的，因此它可以在负载均衡器后面运行，也可以运行多个副本。

## 工具涵盖的内容

- **监视器**：创建和配置监视器，检查其状态并查看其历史。
- **事件响应**：创建、确认和解决事件，添加内部或公开备注，并跟进直到解决。
- **警报**：确认和解决警报，添加备注，管理警报状态和严重程度。
- **团队和值班**：管理团队和值班策略。
- **状态页**：管理状态页并发布公告。
- **计划维护**：创建和管理维护事件。
- **遥测**：查询日志、指标、追踪、异常、监视器日志、安全事件等，只读。

有针对 68 种记录的创建、获取、列出、更新、删除和计数工具，有针对 9 种遥测的列出和计数工具，还有专为事件响应打造的工具。像事件与警报之间的关联这样、创建后没有任何字段可以更改的记录类型，没有更新工具。只读工具带有 `readOnlyHint`，每个会更改内容的工具都带有 `destructiveHint`，因此客户端可以自行执行只读调用，并在做出任何更改之前询问您。`openWorldHint` 标记那些会触及您的项目之外的工具：公共状态页工具；会显示在状态页上并发送给其订阅者的更改，例如新事件、事件状态的变化或公开备注；通过电子邮件发送给尚不必是项目成员的人的邀请；以及创建或更改监视器、数据存储或 BI 工具的工具，因为之后 OneUptime 会访问您提供的地址。失败的工具调用会作为工具结果（`isError: true`）返回，其中包含 `statusCode`、详细信息和建议，而不是作为 MCP 协议错误返回，因此代理可以读取失败原因并自行纠正。 默认情况下，`tools/list` 返回精选的 `core` 工具集（最多 60 个工具），让 IDE 客户端保持在工具数量限制内；附加 `?toolsets=core,incidents,monitors,telemetry` 或 `?toolsets=all` 可选择列出的工具分组。日期和颜色字段除类型化对象外，也接受纯 ISO-8601 字符串（`"2026-07-04T00:00:00Z"`）和十六进制颜色（`"#ff0000"`）。

## 开始之前

- 一个 OneUptime 实例：OneUptime Cloud 或自托管。
- 一个 MCP 客户端，例如 Claude Code、Claude、带 GitHub Copilot 的 VS Code 或 Cursor。
- 用于登录的 OneUptime 账户，或者供无人值守运行的代理使用的 OneUptime API 密钥。公共状态页工具两者都不需要。
- 在 OneUptime Cloud 上，需要 Growth 或更高的套餐：连接 MCP 客户端与 API 密钥在相同的套餐中提供。

## 连接客户端

只把服务器的地址交给客户端，其他什么都不用。客户端第一次需要您的数据时，会在浏览器中打开 OneUptime 让您登录（参见 [使用 OneUptime 登录](#使用-oneuptime-登录)）。在自托管实例上，请用 `https://your-oneuptime-domain.com/mcp` 代替 `https://oneuptime.com/mcp`。

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
然后在 Claude Code 中运行 `/mcp`，选择 **oneuptime** 进行登录。
@tab Claude
在 Claude 中，打开 **Customize → Connectors**，选择 **Add custom connector**，然后输入 `https://oneuptime.com/mcp`。Claude 第一次需要您的数据时，会请您登录 OneUptime。
@tab VS Code
把以下内容添加到您的 MCP 配置中（配置的位置参见 [带 GitHub Copilot 的 VS Code](#带-github-copilot-的-vs-code)）。启动服务器时，VS Code 会打开 OneUptime 让您登录：
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
在 ChatGPT 中打开设置 > 应用和连接器，选择创建，然后输入 `https://oneuptime.com/mcp`。ChatGPT 首次需要您的数据时，会请您登录 OneUptime。
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
然后运行 `codex mcp login oneuptime` 登录。
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

任何其他支持 MCP 授权的客户端都以相同方式工作：把地址交给它，它会自己发现其余的一切。协议请参见 [登录（OAuth 2.1）](#登录oauth-21)。

仪表板中也有这些步骤，并已填好您实例的地址：**项目设置 → 人工智能 → MCP 服务器**。此外，在任何资源（监视器、事件、状态页等）中，展开其侧边菜单中的 **开发者** 并选择 **AI 助手**：该页面还会建议包含该资源及其 ID 的提示词，让助手能立即找到它。对于 MCP 服务器还没有工具的资源（例如监视器组），该页面会展示能运行命令的助手如何改用 REST API 来处理它。

## 使用 OneUptime 登录

最简单的连接方式是只把服务器的地址交给您的 MCP 客户端。客户端第一次需要您的数据时，会在浏览器中打开一个 OneUptime 页面：

:::steps
1. 如果尚未登录，请登录 OneUptime。
2. 选择客户端要在其中工作的项目。
3. 选择 **读取和写入** 或 **只读**。
4. 点击 **授权**。
:::

之后客户端在该项目中以您的身份操作。没有需要创建、复制或轮换的 API 密钥，也不会在配置文件中存储任何机密。

已连接的客户端可以做什么：

- **它拥有您的权限，绝不会更多。** 您的团队允许您在项目中做的事，就是客户端能做的事。如果您的角色发生变化或您离开项目，从客户端的下一个请求起就会生效。离开项目也会断开客户端：其授权会被删除，如果您重新加入项目，需要重新连接它。
- **只读就是只读。** 授权为只读的客户端可以使用 `get_`、`list_` 和 `count_` 工具。创建、更新、删除、确认或解决的工具会被 MCP 服务器及其背后的 OneUptime API 拒绝。您永远无法给客户端超出其请求的访问权限。
- **它只用于一个项目。** 要使用另一个项目，请重新连接客户端并选择那个项目。
- **它只能通过 MCP 服务器工作。** 客户端的访问令牌只被 MCP 端点接受，其他任何地方都不接受。它不能用来直接调用 OneUptime REST API。
- **实例管理员也没有特殊待遇。** 由主管理员连接的客户端只拥有此人的团队在该项目中授予的权限，而不是整个实例的访问权限。

### 管理已连接的客户端

通过登录连接的每个客户端都列在 **项目设置 → 人工智能 → MCP 服务器** 的 **已连接的 MCP 客户端** 下，并显示是谁连接的、可以做什么以及上次使用的时间。您能看到自己连接的客户端；项目所有者和项目管理员能看到所有人的客户端。

点击 **断开连接** 可让客户端退出登录。它会立即停止工作。

只要客户端一直在使用，它就保持连接。30 天未使用的客户端必须重新登录。

### 控制谁可以连接客户端

默认情况下，每个项目成员都可以连接 MCP 客户端。要阻止某个团队的成员这样做，请打开该团队的 **权限** 页面，打开底部的 **更多设置**，然后在 **阻止权限** 下添加 **Authorize MCP Client** 权限。这些成员已经连接的客户端会立即停止工作。

如果项目要求单点登录，请在授权客户端之前先在浏览器中使用 SSO 登录项目。客户端的连接只在该 SSO 登录有效期间持续；当它过期，或者您登录时使用的 SSO 提供商被关闭或删除时，请重新连接客户端。

在 OneUptime Cloud 上，连接 MCP 客户端与 API 密钥在相同的套餐中提供（Growth 及以上）。

在 Enterprise Edition 中，已连接的客户端所做的每项更改都会以连接者的名义记录在审计日志中，并附上客户端的名称。使用 API 密钥所做的更改会显示密钥的名称。

## 获取 API 密钥

对于无人值守运行的代理（例如计划任务或 CI 流水线），没有人能去登录，这时请使用 API 密钥。

:::steps
### 创建密钥

转到 **项目设置 → 高级 → API 密钥**，然后点击 **创建API 密钥**。给它起一个名称，例如 "MCP Server"。

### 选择它可以做什么

在 **访问** 下，为只读取的代理选择 **查看者**，为还要创建、更新和删除的代理选择 **项目管理员**（参见 [API 密钥权限](#api-密钥权限)）。

### 复制密钥

点击 **创建API 密钥**。OneUptime 会在 **复制你的 API 密钥** 对话框中显示一次密钥：请在点击 **完成** 之前复制它。
:::

API 密钥属于一个项目：MCP 服务器从密钥中获取项目，因此创建工具从不需要 `projectId` 参数。

> [!WARNING]
> 永远不要把主密钥交给 AI 代理。OneUptime 主 API 密钥也会在这个请求头中被接受，并授予整个实例的管理员访问权限。请始终使用只具备代理所需最少权限的项目 API 密钥：对于所有 `get_`、`list_` 和 `count_` 工具，只读密钥就足够了。

## 使用 API 密钥连接

在 `x-api-key` 请求头中发送密钥。携带 API 密钥的请求永远不会被要求登录。在自托管实例上，请用您自己的域名代替 `oneuptime.com`。

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
把以下内容添加到 `claude_desktop_config.json`，它在 macOS 上位于 `~/Library/Application Support/Claude/`，在 Windows 上位于 `%APPDATA%\Claude\`，在 Linux 上位于 `~/.config/Claude/`：
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
带有 `"password": true` 的输入变量会在服务器启动时询问密钥，而不是以明文保存它：
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## 带 GitHub Copilot 的 VS Code

VS Code 1.99 及更高版本在 GitHub Copilot Chat 中原生支持 MCP 服务器。

:::steps
### 检查所需条件

VS Code 1.99 或更高版本，已安装并登录 GitHub Copilot 扩展，并已开启 GitHub Copilot Chat。

### 打开 MCP 配置

按 `Ctrl+Shift+P`（macOS 上为 `Cmd+Shift+P`），输入 "MCP: Open User Configuration" 并按 Enter。它会打开或创建 `mcp.json` 文件。如果只用于一个工作区，请改为在其中创建 `.vscode/mcp.json`。

### 添加 OneUptime

粘贴上面的 VS Code 配置：不带密钥用于登录的那个，或者带 API 密钥的那个。

### 启动服务器

按 `Ctrl+Shift+P`（macOS 上为 `Cmd+Shift+P`），输入 "MCP: List Servers"，然后选择 **oneuptime** 启动它。VS Code 第一次会询问您是否信任该服务器，然后请您登录或输入 API 密钥。

### 询问 Copilot

以代理模式打开 GitHub Copilot Chat 并提问，例如"我在 OneUptime 中有哪些监视器？"、"给我看看最近的事件"或"为 https://example.com 创建一个新的监视器"。
:::

## 身份验证

MCP 服务器有三种工作方式。

### 公共工具（无需身份验证）

无需 API 密钥或登录，客户端就可以使用公共工具：

- **`oneuptime_help`**：关于 OneUptime MCP 工具的帮助和指导
- **`oneuptime_list_resources`**：资源以及每种资源可以做什么
- **`oneuptime_describe_resource`**：资源的字段，以及如何按字段筛选、排序和选择
- **`search_docs`**：搜索 OneUptime 内置文档
- **`read_docs`**：以完整 Markdown 读取文档页面
- **`get_public_status_page_overview`**：公共状态页的概览
- **`get_public_status_page_incidents`**：公共状态页的事件
- **`get_public_status_page_scheduled_maintenance`**：它的维护事件
- **`get_public_status_page_announcements`**：它的公告

公共状态页工具接受状态页的 ID（UUID）或其域名。如果只使用这些工具，请只用地址连接，不带任何凭据：

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

状态页的所有者可以为该页面关闭 MCP 访问：在状态页侧边菜单的 **高级** 部分中打开 **共享与报告**，打开 **MCP** 选项卡，然后关闭 **启用 MCP 服务器**。开关一经切换就会保存。MCP 访问默认开启。关闭期间，四个 `get_public_status_page_*` 工具会对该状态页返回错误；状态页网站、其 RSS 源和公共 JSON API 不受影响，需要登录的状态页工具（`get_status_page`、`list_status_pages` 等）在该页面所属的项目中仍然可用。

### 登录（OAuth 2.1）

其他所有工具都需要知道是谁在调用。不发送凭据就调用其中某个工具的客户端，会收到 `401 Unauthorized`，并带有一个指向服务器受保护资源元数据的 `WWW-Authenticate` 头。这就是 MCP 客户端据以让您登录的信号；`initialize`、`tools/list` 和公共工具从不要求登录。

服务器实现了 [MCP 授权规范](https://modelcontextprotocol.io/specification/latest/basic/authorization)：

- **流程**：带 PKCE（仅 `S256`）的 OAuth 2.1 授权码。访问令牌以 `Authorization: Bearer` 发送。
- **发现**：受保护资源元数据（RFC 9728）和授权服务器元数据（RFC 8414）。颁发者和资源都是 `https://<host>/mcp`。
- **客户端身份**：Client ID Metadata Document（客户端 ID 是服务器获取的 `https` URL），或动态客户端注册（RFC 7591）。无需管理员注册任何客户端。
- **范围**：`get_`、`list_` 和 `count_` 工具使用 `mcp:read`；`mcp:write` 加上所有会更改内容的工具，并包含 `mcp:read`。只读令牌调用写入工具时会收到 `403`，并带有 `error="insufficient_scope"`。
- **令牌有效期**：访问令牌的有效期为一小时。刷新令牌的有效期为 30 天，每次使用时都会被替换；使用已被替换的刷新令牌会结束连接。
- **资源指示符**（RFC 8707）：令牌是为 `https://<host>/mcp` 签发的，其他任何地方都不接受。
- **撤销**（RFC 7009）：撤销任一令牌都会结束连接。

### API 密钥

无人值守运行的代理会在以下请求头之一中发送 OneUptime API 密钥：

- `x-api-key`：您的 OneUptime API 密钥
- `Authorization`：带有您 API 密钥的 bearer 令牌（例如 `Bearer your-api-key-here`）

`Bearer` 方案不区分大小写。携带 API 密钥的请求永远不会被要求登录。

在 OneUptime Cloud 上，只有当项目处于 **Growth** 或更高套餐时，API 密钥才能使用。低于该套餐时，所有需要密钥的工具都会返回 `402`，并附上指明套餐的消息，同时告诉代理不要重试。不会删除任何内容：项目回到 Growth 后，密钥会原样恢复可用，无需重新连接任何东西。通过登录连接的客户端以人的身份操作，因此会继续工作（[低于套餐时的 API 密钥和 SCIM](/docs/api-reference/api-reference#低于其套餐时的-api-密钥和-scim)）。

## 可用端点

| 端点 | 方法 | 说明 |
| --- | --- | --- |
| `/mcp` | POST | 用于工具调用和其他操作的 JSON-RPC 请求 |
| `/mcp` | GET | 不带 SSE `Accept` 头时：服务器的简短 JSON 说明。带有时：`405`，因为无状态服务器不提供独立的 SSE 流（遵循规范的客户端没有它也会继续） |
| `/mcp` | DELETE | 不执行任何操作：服务器是无状态的，因此没有要结束的会话 |
| `/mcp/health` | GET | 健康检查 |
| `/mcp/tools` | GET | 工具列表，以普通 REST 提供 |

登录的 MCP 客户端还会使用下面的 OAuth 端点。客户端会自行找到它们；这里列出它们，是为了编写客户端或设置代理服务器的人。

| 端点 | 方法 | 说明 |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | 受保护资源元数据（RFC 9728）。也位于 `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | 授权服务器元数据（RFC 8414）。也位于 `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | 授权端点：客户端把您的浏览器发送到这里进行登录 |
| `/mcp/oauth/token` | POST | 令牌端点：交换授权码或刷新令牌 |
| `/mcp/oauth/register` | POST | 动态客户端注册（RFC 7591） |
| `/mcp/oauth/revoke` | POST | 令牌撤销（RFC 7009） |

要检查服务器是否在运行并列出其工具：

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Data Observability**: `get_data_table_lineage`, whose route is not served yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))
- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))
- **AI and automation**: `watch_pull_request_in_production`, `get_pull_request_production_verdict`, which wait for an outside pull request's production watch ([issue 14464](https://github.com/OneUptime/oneuptime/issues/14464))

Every other tool this page names works.

## 用于事件响应的工具

除了每种记录的工具之外，服务器还有专为响应事件和警报而打造的工具：

- **`acknowledge_incident`** / **`resolve_incident`**：把事件移到项目的 Acknowledged 或 Resolved 状态，与仪表板的按钮作用相同
- **`acknowledge_alert`** / **`resolve_alert`**：对警报执行同样的操作
- **`add_incident_note`**：使用 `visibility: "internal"`（仅能查看该事件的人可见，默认）或 `visibility: "public"`（发布到状态页）为事件添加备注。支持 Markdown
- **`add_alert_note`**：为警报添加内部备注

典型的流程：`list_incidents` → `acknowledge_incident` → 用 `list_logs` 调查 → `add_incident_note`（公开） → `resolve_incident`。

**`oneuptime_whoami`** 工具返回您的凭据所属的项目（其 ID 和名称）。对于已登录的客户端，它还会说明以谁的身份登录以及是否可以进行更改。这是代理了解自身处境的理想首次调用，并且由于创建工具会从凭据中获取 `projectId`，代理永远不必传递项目 ID。

**`get_setup_health`** 工具会检查项目中配置错误或缺失的项（未配置值班策略的监视器、未验证的通知方式、离线探测器、无监视器的状态页），并返回每项发现的建议修复方法。它不会更改任何内容。 It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

**`oneuptime_call_read_tool`** 工具可运行通过 `oneuptime_list_resources` 发现的任何项目只读工具（例如 `list_security_events`、`get_runbook` 或 `get_data_table_lineage`），即使它未直接列在默认的 `core` 工具集中。传入 `tool` 以及可选的 `arguments` 对象即可。它不会修改任何内容并会拒绝写入工具；要调用 `core` 之外的写入工具，请使用 `?toolsets=all` 或对应领域工具集连接。

**`get_data_table_freshness`** 工具在智能体使用数据之前，告诉它 Data Observability 监视的某张表是否新鲜：按表自身的节奏判断是新鲜还是延迟、最后一次变更的时间、未关闭的警报，以及写入该表的每条管道最近一次运行的结果。`table` 传入 `schema.table`、仅表名或其 ID。它不做任何更改。

**`get_data_table_lineage`** 工具在智能体更改某张表或信任其数据之前，告诉它 Data Observability 监视的这张表由什么构建、由它构建了什么：延迟、被删除、有未关闭的警报或其管道上次运行失败的上游和下游表，由近及远，每张表都附上相隔几步，然后是其余的表、从外部加载其来源的管道，以及基于它构建的 BI 仪表板。它每个方向走三步，用 `depth` 最多五步。`table` 的传法与 `get_data_table_freshness` 相同。它不做任何更改。

**`oneuptime_move_in_list`** 工具把有序列表中的一行（例如事件严重性、事件状态或监视器状态）移到另一行的位置，与在仪表板中拖动它的效果相同：两者之间的行各移动一位，它返回编号发生变化的每一行。传入 `resource`（例如 `Incident Severity`）、该行的 `id`，以及 `placeOfId`，即它要占据其位置的那一行的 ID。用其 `update_` 工具写入某行的编号只会放置该行，排在已有该编号的任何行旁边。

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## 用于设置的工具

服务器还提供询问 AI 的设置操作，每个只需一次调用：设置你想要的结果，而不是一次创建一条记录。每个操作都会创建询问 AI 和引导式设置针对相同回答所创建的记录，并经过相同的检查：

- **`set_up_website_monitoring`**：为一个地址创建网站或 API 监视器，地址无响应或返回错误时会打开事件。它归你所有，已有监视器检查的地址不会再建第二个
- **`set_up_service_monitor`**：为发送遥测数据的服务创建遥测引导式设置推荐的监视器之一，针对失败的请求、缓慢的请求、未处理的异常或错误日志激增。它会为你的团队打开警报，服务已有的监视器不会再建第二个
- **`set_up_paging`**：在尚未呼叫任何人的项目中创建第一个值班策略，在每个新事件和每个新警报时呼叫你以及你指定的人和团队
- **`add_to_on_call_policy`**：把成员和团队添加到项目已有的值班策略，加到其中一个级别，或作为无人确认时呼叫他们的新级别。已被某个级别呼叫的人不会被重复添加。已受邀但尚未加入的人按受邀地址添加，加入后才会被呼叫。没有受邀加入项目的地址不会被添加
- **`invite_people`**：通过电子邮件邀请人员加入项目。每个人都会收到以你的名义发出的邀请邮件，已在项目中的地址不会再次邀请。他们加入后才会被呼叫，在此之前 `add_to_on_call_policy` 就可以按地址把他们添加到值班策略
- **`set_how_to_reach_me`**：呼叫如何联系到你，例如立即发短信，五分钟后打电话。它会替换你在如何联系我中的设置，并且只使用你已验证的方式。管理员为你添加的短信或通话号码，如果服务器在你验证之前就会向它发送呼叫，在这里也算作已验证
- **`publish_status_page`**：一个公开的状态页，显示你指定的监视器
- **`add_monitors_to_status_page`**：把监视器添加到项目已有的状态页
- **`who_is_told`**：监视器宕机时会通知谁，以及什么会导致联系不到某人。它不做任何更改

它们以通过 OAuth 登录的你的身份执行：项目 API 密钥无法使用其中会创建内容的八个工具。你的客户端会在每个工具之前询问你，其回答会说明创建了什么。缺少的内容，例如权限、地址或套餐中的余量，会在创建任何内容之前说明。

## 数据安全工具

服务器还提供 [询问 AI 的数据安全操作](/docs/data-security/integrations#询问-ai)，每项一次调用。每项都在相同的检查之后，以你的身份和权限，进行与数据安全中其按钮完全相同的更改：

- **`query_data_security_proposals`**：OneUptime AI 提议并等待人来处理的内容，风险最高的排在最前。使用 `which: "data-types"` 时，返回它发现但扫描尚未查找的数据类型：每个的名称、类别和敏感度、证明方式，以及所在的数据存储和字段，从不包含值。它不更改任何内容
- **`draft_data_security_rule`**：根据句子起草的数据驻留、所有者或标签规则，例如“欧盟的个人数据必须留在欧盟”，以及它今天匹配的数据存储。它不更改任何内容
- **`scrub_data_security_finding`**：对遥测中的发现执行 **清除**
- **`judge_data_security_finding`**：**确认**，或附上理由标记为 **不敏感**，并对类似的发现作出相同决定
- **`change_data_security_issue`**：**重新打开**、**分配**、**接受风险** 或 **不是问题**
- **`set_data_store_owners`**：添加或移除数据存储的所有者
- **`save_data_security_rule`**：`draft_data_security_rule` 起草的规则
- **`respond_on_data_store`**：通过数据存储的云连接执行的响应操作，例如 **阻止公开访问**
- **`fix_data_security_issue_with_ai`**：**用 AI 修复**，由某人审查并合并的拉取请求
- **`decide_data_security_proposal`**：对提议选择 **批准** 或 **隐藏**

对于其中一些操作，询问 AI 会在每种模式下先用卡片询问人，卡片说明会更改什么、什么会停止工作以及成本是什么：对数据存储执行响应、**不敏感**、**接受风险**、**不是问题**、更改数据存储的所有者、保存规则、决定提议、有内容读取的清除，以及在会因严重问题呼叫某人的项目中执行 **确认**。此服务器无法向你显示这张卡片，因此会拒绝这些操作，说明原因，并指出你在 OneUptime 中进行更改的页面。没有卡片就绝不会执行。

创建、更新和删除工具也遵循同样的规定，无论是通过 OAuth 登录的客户端还是 API 密钥，也无论其权限如何：进行其中任一更改的写入都会以相同的措辞被拒绝，并指出同一个页面。`update_data_security_issue` 不会将 `status` 设为 `Accepted` 或 `Not an issue`，`update_data_store_finding` 不会开启 `isSuppressed`，在会因严重问题呼叫某人的项目中也不会开启 `isConfirmed`，`create_residency_rule` 也不会保存任何规则。对于 OneUptime AI 无论其规则如何规定都会先询问人的更改，这些工具同样不会进行：在 `disabledDataTypeIds` 中关闭的数据类型、在 `scanExclusions` 中排除在数据存储扫描之外的位置，或无需任何人批准就遏制威胁或对数据存储执行响应的安全剧本步骤。此外，`update_label` 不会把表明生产的标签（例如 `Production` 或 `env: prod`）重命名为不表明生产的名称，`delete_label` 也不会删除这样的标签：这样的标签会让带有它的云资源不受非工作时间计划和无需询问即执行的 AI 规则影响，拒绝时会指出进行更改的 **项目设置 → 基础 → 标签**。

其他所有写入都照常进行：重新打开、分配或解决问题，将发现重新标记为敏感，重命名或关闭规则，重新开启数据类型，重命名或删除其他任何标签。`oneuptime_describe_resource` 会说明资源的哪些写入会被拒绝，并告诉代理不要重试被拒绝的写入，也不要换一种方式进行。

其他操作以你通过 OAuth 登录的身份执行：项目 API 密钥不能使用它们，只能使用不更改任何内容的那两个。在自托管服务器上，`MCP_READ_ONLY=true` 只保留不更改任何内容的工具，而 `MCP_ALLOW_DESTRUCTIVE=false` 会拒绝移除数据存储的所有者，因为这会删除他们。

## 查询遥测

日志、指标、追踪（span）、异常、监视器日志和其他种类的遥测以只读的 `list_` 和 `count_` 工具提供（`list_logs`、`list_metrics`、`list_spans`、`list_exception_instances`、`list_monitor_logs` 及其对应的 `count_` 工具）。遥测通过 OpenTelemetry 传入，因此没有创建工具。

查询遥测时请始终指定时间范围。查询字段接受一个值或一个运算符对象：

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

运算符有 `EqualTo`、`NotEqual`、`IsNull`、`NotNull`、`EqualToOrNull`、`GreaterThan`、`LessThan`、`GreaterThanOrEqual`、`LessThanOrEqual`、`InBetween`、`Search` 和 `Includes`。排序值为 `"ASC"` 或 `"DESC"`。

`list_` 和 `count_` 工具接受任意字段，这样工具列表就小到客户端可以一次加载。要查看资源的字段、每个字段的含义以及它接受的运算符，代理会用资源或它的某个工具（例如 `Incident` 或 `list_incidents`）调用 `oneuptime_describe_resource`。

事件、监视器以及其他各类记录的其余 `list_` 工具，排序方式与 API 相同：字段接受一个方向，或接受 `{ "direction": "DESC", "nulls": "LAST" }`，把该字段没有值的记录放在最后；指向一条记录的关系按其所指定记录的某个字段排序，如 `{ "incidentSeverity": { "order": "ASC" } }`。`oneuptime_describe_resource` 会把每个这样的关系标记为 `sort`，并在 `sortBy` 下列出可用来排序的字段。

## 字段选择和分页

`get_` 和 `list_` 工具接受一个可选的字段名数组 `select`。默认情况下，除较重的字段（JSON、很长的文本和 HTML 列）外，所有可读字段都会返回，较重的字段必须在 `select` 中请求。状态和严重性会在 ID 旁附带名称一起返回：事件的 `currentIncidentState` 返回为 `{"_id": ..., "name": "Resolved", "isResolvedState": true}`，其 `incidentSeverity` 附带 `name`，警报的状态和严重性也是如此，监视器的 `currentMonitorStatus` 则说明它是正常运行还是离线。因此，代理仅凭 `list_incidents` 就能说出哪些事件仍未解决，以及每个事件有多严重。

列表工具使用 `limit`（默认 10，最多 100）和 `skip` 分页，每个列表回答都会准确说明它返回了什么：

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## 使用示例

### 日常问题

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### 监视器和事件

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### 状态页

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### 公共状态页查询（无需 API 密钥）

这些示例无需凭据，只用公共状态页工具即可运行：

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### 一次完成多个步骤

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## API 密钥权限

| 代理要做什么 | 在 **访问** 下选择 |
| --- | --- |
| 只读取 | **查看者**，或在密钥的页面上添加读取权限 |
| 还要创建、更新和删除 | **项目管理员**，或在密钥的页面上添加项目管理员角色 |

只给每个密钥所需的最少权限，定期轮换密钥，为每个环境使用单独的密钥，并在 OneUptime 中关注每个密钥的操作。

## 自托管配置

在自托管实例上，登录开箱即用。有两个设置可以改变它：

| 环境变量 | Helm 值 | 作用 |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | 设为 `true` 可关闭登录。OAuth 端点不再提供服务，MCP 服务器只接受 API 密钥。不会删除任何内容；重新开启后，已连接的客户端会恢复工作。 |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | 在无法访问互联网的实例上设为 `true`。客户端可以用一个由 OneUptime 获取的 URL 来标识自己；设置此项后，客户端会改为直接向您的实例注册，这不需要任何出站请求。 |

如果您在 OneUptime 前面运行自己的反向代理，请把 `/.well-known/oauth-protected-resource` 和 `/.well-known/oauth-authorization-server`（以及它们下面的所有内容）连同 `/mcp` 一起转发给 OneUptime。随附的 ingress 已经这样做了。

服务器根据 `HOST` 和 `HTTP_PROTOCOL` 设置构建每个 OAuth URL，因此它们必须与人们访问您实例所用的地址一致。

## 故障排除

### 登录问题

- **客户端从不要求我登录**：客户端可能不支持 MCP 授权，或者它配置了一个优先生效的 API 密钥请求头。删除该请求头即可改为登录。
- **我的项目在授权页面上显示为灰色**：页面会在项目名称旁说明原因：项目的套餐不包括连接 MCP 客户端；项目要求 SSO，而此浏览器尚未用 SSO 登录该项目；或者您的团队被阻止连接客户端。
- **工具被以 "read-only" 拒绝**：客户端被授权为只读。请重新连接并选择 **读取和写入**。
- **客户端停止工作**：它被断开了、30 天未使用、您被移出了项目，或者项目的 SSO 登录已过期或其提供商被关闭。请重新连接。
- **自托管 - 客户端说找不到授权服务器**：检查 `HOST` 和 `HTTP_PROTOCOL` 是否与您的公共地址一致，以及您的代理服务器是否转发了 `/.well-known/oauth-*` 路径。

### 权限错误

API 密钥（对于已登录的客户端，则是您自己的账户）需要正确的权限：列出记录需要读取权限，创建和更新记录需要写入权限，删除记录需要删除权限。

### 连接问题

检查 OneUptime 地址是否正确且可以访问、API 密钥是否有效，以及健康检查端点是否有响应（参见 [可用端点](#可用端点)）。

### 无效的 API 密钥

- 在 OneUptime 设置中检查 API 密钥，确保没有多余的空格或字符
- 检查密钥是否已过期
- 在 OneUptime Cloud 上，如果返回的 `402` 说 API 密钥需要 Growth 套餐，说明项目低于该套餐：在 **项目设置 → 账单和发票 → 账单** 中升级项目，同一个密钥就会恢复可用

### 会话错误

MCP 服务器是无状态的：它既不发放也不跟踪会话 ID，因此每个请求在任何副本上都能工作。发送来自旧版服务器的 `mcp-session-id` 请求头的客户端可以省略它；它会被忽略。请更新期望服务器返回会话 ID 的旧客户端配置。

## 可用资源

| 领域 | 带有创建、获取、列出、更新、删除和计数工具的记录 |
| --- | --- |
| 监控 | Monitor, Monitor Status, Monitor Status Event |
| 事件 | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| 警报 | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| 状态页 | Status Page, Status Page Announcement |
| 计划维护 | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| 团队和值班 | Team, On-Call Policy, On-Call Schedule |
| 标签 | Label |
| 服务、SLO 和主机 | Service, Service Level Objective, Host |
| 工作流和运维手册 | Workflow, Runbook |
| 安全 | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| 数据安全 | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| 数据可观测性 | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| 云 | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| 领域 | 只有列出和计数工具的遥测 |
| --- | --- |
| 可观测性 | Log, Metric, Span, Exception Instance, Monitor Log |
| 安全 | Security Event, Threat Intel Indicator |
| 变更和成本 | Change Event, Kubernetes Cost Allocation |

工具以蛇形命名法命名：`create_incident`、`get_incident`、`list_incidents`、`update_incident`、`delete_incident` 和 `count_incidents`，遥测则为 `list_logs` 和 `count_spans`。`create_incident` 和 `create_alert` 还接受 `ownerUsers` 和 `ownerTeams`：从一开始就拥有该记录的用户和团队的 ID，他们会收到记录已创建的通知。

## 后续步骤

:::cards
- [询问 AI](/docs/ai/ask-ai): 改为在 OneUptime 内部询问您的项目。
- [OneUptime API 参考](/docs/api-reference/api-reference): 每个工具背后的 REST API。
- [权限](/docs/permissions/index): 角色、团队或 API 密钥可以做什么。
:::
