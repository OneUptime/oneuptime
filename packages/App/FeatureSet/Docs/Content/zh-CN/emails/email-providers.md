# 电子邮件提供商

通过电子邮件提供商的 HTTPS API 而不是 SMTP 服务器发送 OneUptime 的邮件，支持 Amazon SES、SendGrid、Mailgun、Postmark 和 Resend。项目可以为 SMTP 配置选择一个提供商，自托管安装也可以通过提供商发送其自身的所有邮件。API 通过 443 端口上的 HTTPS 访问，因此即使网络封锁了 SMTP 端口，邮件也能照常发出；每个提供商的密钥都会加密存储。

:::cards
- [Amazon SES](#amazon-ses): IAM 访问密钥、您的 AWS 账户中的 IAM 角色或服务器自身的 IAM 角色，以及发件人通过验证的区域。
- [SendGrid](#sendgrid): 具有 Mail Send 权限的 API 密钥。
- [Mailgun](#mailgun): API 密钥、发信域名及其区域。
- [Postmark](#postmark): 服务器的 API 令牌。
- [Resend](#resend): 具有发送权限的 API 密钥。
- [环境变量](#通过环境变量设置服务器的电子邮件): 通过 Helm values 或 `config.env` 设置自托管服务器的电子邮件。
- [故障排查](#故障排查): 各提供商的拒绝分别意味着什么。
:::

## 选择提供商

:::tabs
@tab 项目
在 **项目设置 > 通知 > 通知渠道** 中展开 **更多设置**，在 **自定义 SMTP 配置** 卡片中点击 **创建SMTP 配置**。在 **提供商** 步骤中输入 **名称** 并选择提供商。下一步会询问该提供商的设置，**发件人** 步骤则询问 **发件人邮箱** 和 **发件人名称**。保存后，可使用配置所在行的 **发送测试电子邮件** 检查它是否正常工作。
@tab 自托管实例
在 Admin Dashboard 中打开 **设置**，然后打开 **通知 > 电子邮件**。在 **电子邮件服务器设置** 卡片中点击 **编辑服务器**，并将 **邮件服务器类型** 设置为该提供商。提供商的卡片会出现在其下方，例如 **Amazon SES 设置**：点击它的编辑按钮，例如 **编辑 Amazon SES**，然后填写提供商的设置和 **发件人** 步骤。在填写完所需的全部内容之前，该卡片会说明缺少什么，每封邮件都会被拒绝，并指明需要填写的设置。 通过代码部署的服务器也可以改用环境变量设置它们：请参阅 [通过环境变量设置服务器的电子邮件](#通过环境变量设置服务器的电子邮件)。
:::

| 提供商 | 需要填写的内容 | OneUptime 发送到的地址 |
| --- | --- | --- |
| Amazon SES | 访问密钥 ID、私有访问密钥、区域 | `https://email.<region>.amazonaws.com`（SES API v2） |
| SendGrid | API 密钥 | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API 密钥、域名、区域 | `https://api.mailgun.net` 或 `https://api.eu.mailgun.net` |
| Postmark | 服务器 API 令牌 | `https://api.postmarkapp.com/email` |
| Resend | API 密钥 | `https://api.resend.com/emails` |

每封邮件都会带上纯文本部分，图片（OneUptime 的徽标、截图）则作为内联附件发送。当提供商限制您的发送速率，或在其自身一侧出错时，OneUptime 会按提供商要求的时间等待后重试；其他任何拒绝都会连同提供商的回复一起保存在通知日志中。

## Amazon SES

:::steps
### 验证发件人

在 [Amazon SES 控制台](https://console.aws.amazon.com/ses/) 中，切换到您将用于发送的区域，在 **Identities** 下验证您的发件地址或其域名。在您的账号仍处于 SES 沙箱期间，还需要逐一验证收件人，或者申请生产访问权限。

### 创建访问密钥

为 OneUptime 创建一个 IAM 用户，为其附加允许对您的身份执行 `ses:SendEmail` 的策略，然后为该用户创建访问密钥：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

在 AWS 上自托管的安装也可以不用密钥，而是附加同一策略，[使用服务器的 IAM 角色登录](#使用服务器的-iam-角色登录)。 项目的配置也可以不用密钥，而是[使用您的 AWS 账户中的 IAM 角色登录](#使用您的-aws-账户中的-iam-角色登录)。

### 填写 Amazon SES 步骤

将 **认证类型** 保留为 **访问密钥**，输入 **访问密钥 ID** 和 **私有访问密钥**，以及您的身份通过验证的 **区域**，例如 `us-east-1`。
:::

### 使用服务器的 IAM 角色登录

自托管的安装可以以 IAM 角色身份发送自己的邮件，OneUptime 中不存储任何访问密钥：在 AWS 上是 AWS 赋予服务器的角色，在其他任何地方是它通过 IAM Roles Anywhere 登录的角色。凭证会在数小时内过期，OneUptime 会在过期前获取新的凭证。这仅适用于服务器自己的邮件：服务器的角色是服务器自己的 AWS 身份，而不是某个项目的。项目的 Amazon SES 配置使用访问密钥登录，或使用[您的 AWS 账户中的 IAM 角色](#使用您的-aws-账户中的-iam-角色登录)登录。

为角色附加上面的策略，然后以该角色运行 OneUptime：

:::tabs
@tab Amazon EKS
使用服务账户的 IAM 角色时，用信任集群 OIDC 提供商的信任策略创建角色，并让 Helm Chart 创建一个带有该角色 ARN 的服务账户。OneUptime 的 app 和 worker Pod 以该账户运行：

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

使用 EKS Pod Identity 时，改为在角色和该服务账户之间创建 Pod Identity 关联，并省略注解。
@tab Amazon ECS
将角色设置为 OneUptime 任务定义的 **Task role**。
@tab Amazon EC2
将角色作为实例配置文件附加到实例。如果 OneUptime 在实例上的 Docker 中运行，请将实例元数据的跃点限制提高到 2，以便容器能够访问它：

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
在 AWS 之外，在你自己的服务器上或另一个云中，服务器通过 IAM Roles Anywhere 以角色身份登录，它用 X.509 证书换取角色的凭证。在 IAM Roles Anywhere 中，为你的证书颁发机构创建一个信任锚（trust anchor），并为该角色创建一个 profile。然后把 AWS 的凭证助手 `aws_signing_helper`，与证书、其私钥以及一个 AWS 配置文件放在同一个文件夹中，该配置文件中的 profile 将助手作为其 `credential_process` 运行：

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

使用 Docker Compose 时，在 `docker-compose.yml` 旁边的 `docker-compose.override.yml` 中以只读方式挂载该文件夹，并指定文件和 profile：

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

使用 Helm Chart 时，通过 `extraVolumes` 和 `extraVolumeMounts` 从一个 Secret 挂载配置、证书及其密钥，通过 `extraEnv` 设置 `AWS_CONFIG_FILE` 和 `AWS_PROFILE`，并把助手放进基于 OneUptime 镜像构建的镜像中：一个 Secret 最多容纳 1 MB。OneUptime 运行助手时不经过 shell，使用其完整路径，最长 30 秒，并且只从它自己无法更改的配置文件运行：它能写入的配置文件会被拒绝。
:::

然后在 Admin Dashboard 中点击 **编辑 Amazon SES**，将 **认证类型** 选为 **此服务器的 IAM 角色**，并输入 **区域**。保存后，之前存储的访问密钥会被删除。

OneUptime 按照 AWS SDK 的方式，依次在以下位置查找服务器的凭证：其环境中的 `AWS_ACCESS_KEY_ID` 和 `AWS_SECRET_ACCESS_KEY`、`AWS_PROFILE`、`AWS_CONFIG_FILE` 或 `AWS_SHARED_CREDENTIALS_FILE` 指定的 AWS profile（其密钥或其 `credential_process`）、Web 身份令牌（`AWS_ROLE_ARN` 和 `AWS_WEB_IDENTITY_TOKEN_FILE`）、Amazon ECS 和 EKS Pod Identity 的容器凭证端点，最后是 EC2 的实例元数据服务（IMDSv2）。这三者都未设置时，OneUptime 不会读取任何 AWS 配置文件。

### 使用您的 AWS 账户中的 IAM 角色登录

项目的 Amazon SES 配置可以使用您自己的 AWS 账户中的 IAM 角色登录，这样 OneUptime 中不存储任何密钥。OneUptime 使用自己的 AWS 身份和一个只有您的项目的邮件使用的外部 ID 登录该角色，每个会话持续一小时。为该角色附加上面的策略，以及一个允许 OneUptime 的 AWS 账户凭该外部 ID 进入的信任策略：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

在配置的 **Amazon SES** 步骤中，选择 **你的 AWS 账户中的 IAM 角色** 作为 **认证类型**。在 **角色 ARN** 下方，**在 AWS 中设置角色** 显示您的项目的 **外部 ID**，以及填好 OneUptime 的账户和您的 ID 的这个信任策略，可直接复制。用它创建角色，输入该角色的 **角色 ARN** 和 **区域**，然后在配置所在行点击 **发送测试电子邮件**。保存角色会删除之前存储的任何访问密钥。

OneUptime 在通过角色发送之前会检查该角色，并且绝不会登录：

- 信任策略不要求您的项目外部 ID 的角色：任何知道其 ARN 的项目都可以通过您的账户发送邮件。添加 `sts:ExternalId` 条件并发送一封测试电子邮件，它会立即再次检查该角色。检查大约每天进行一次，并在该角色的 CloudTrail 中显示为一条针对 `sts:AssumeRole` 的 `AccessDenied`。
- OneUptime 自己的 AWS 账户中的角色，无论其信任策略写的是什么。要通过服务器运行所在的账户发送服务器自己的邮件，请改用[服务器的 IAM 角色](#使用服务器的-iam-角色登录)。

外部 ID 是您的项目自己的，并不是机密。Cloud Connect 的 IAM 角色使用另一个外部 ID，因此为其中一方创建的角色绝不会被另一方登录。没有自己的 AWS 身份的服务器（既没有 Cloud Connect 访问密钥，也没有 AWS 凭证）无法登录任何角色，该步骤会说明这一点。

## SendGrid

在 SendGrid 中，打开 **Settings > API Keys**，创建一个具有 **Mail Send** 权限的密钥，并验证您的发件地址（Single Sender Verification）或其域名（Domain Authentication）。在 **SendGrid** 步骤中将该密钥填入 **API 密钥**。

## Mailgun

在 Mailgun 中，添加并验证您的发信域名，例如 `mg.example.com`，然后为其创建发送密钥，或者使用您账号的 API 密钥。在 **Mailgun** 步骤中，输入 **API 密钥** 和 **域名**，并选择创建该域名时所在的 **区域**：Mailgun EU 区域中的域名选择 `EU`，其他域名选择 `US`。**发件人邮箱** 必须是该域名下的地址。沙箱域名只会向其授权的收件人发送邮件。

## Postmark

在 Postmark 中，打开负责发送的服务器，进入其 **API Tokens** 选项卡，复制服务器 API 令牌：账号令牌无法发送邮件。在 **Postmark** 步骤中将其填入 **服务器 API 令牌**。**发件人邮箱** 必须是已确认的发件人签名，或已验证域名下的地址。在 Postmark 批准您的账号之前，它只会向您自己域名下的地址发送邮件。

## Resend

在 Resend 中，在 **Domains** 下添加并验证您的域名，然后在 **API Keys** 下创建一个具有发送权限的 API 密钥。在 **Resend** 步骤中将其填入 **API 密钥**，并使用已验证域名下的 **发件人邮箱**。Resend 自己的测试域名只会向您自己的地址发送邮件。

## 通过环境变量设置服务器的电子邮件

通过代码部署的自托管服务器可以一启动就发送电子邮件，无需手动设置：通过环境变量设置它的电子邮件设置，可以来自 Terraform 或任何部署 OneUptime 的工具。一旦设置了 `GLOBAL_EMAIL_SERVER_TYPE`，服务器就按这些变量所描述的方式发送自己的电子邮件。在 Admin Dashboard 的 **设置** 中，**通知 > 电子邮件** 下保存的设置不再使用，该页面以只读方式显示这些设置，每个字段旁注明设置它的变量。如果要改为在 Admin Dashboard 中设置电子邮件，请将 `GLOBAL_EMAIL_SERVER_TYPE` 留空。项目的 SMTP 配置不受影响。

| 变量 | Helm 值 | 内容 |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`、`sendgrid`、`amazon-ses`、`mailgun`、`postmark` 或 `resend`。只有设置了它，OneUptime 才会读取其他变量 |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | 每封电子邮件的发件地址 |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | 每封电子邮件的发件人名称。`custom-smtp` 和 `sendgrid` 必填 |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp`（为空时也是如此），或 `microsoft-graph`，通过 OAuth 应用经 Microsoft Graph 发送 |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | 邮件服务器，例如 `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | 它的端口，例如 `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` 表示只通过带有效证书的加密连接发送，或 `false`（为空时也是如此） |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password`（为空时也是如此）、`oauth` 或 `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | 登录所用的邮箱，`oauth` 也需要。将它和密码都留空，即不登录直接发送 |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`，或在 `email.existingSecret.name` 中指定的 Secret | 它的密码 |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials`（为空时也是如此）或 `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth 应用的客户端 ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`，或在 `email.existingSecret.name` 中指定的 Secret | 它的客户端密钥；对于 `jwt-bearer`，是 PEM 格式的私钥 |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | 它的令牌 URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | 它的 scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`，或在 `email.existingSecret.name` 中指定的 Secret | SendGrid 的 API 密钥 |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key`（为空时也是如此），或 `server-iam-role`，以服务器的 IAM 角色登录 |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | 访问密钥 ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`，或在 `email.existingSecret.name` 中指定的 Secret | 它的秘密访问密钥 |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | 发件人通过验证的区域，例如 `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`，或在 `email.existingSecret.name` 中指定的 Secret | Mailgun 的 API 密钥 |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | 发信域名，例如 `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us`（为空时也是如此）或 `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`，或在 `email.existingSecret.name` 中指定的 Secret | Postmark 的服务器 API 令牌 |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`，或在 `email.existingSecret.name` 中指定的 Secret | Resend 的 API 密钥 |

只使用服务器类型会读取的变量：`custom-smtp` 使用以 `GLOBAL_EMAIL_SMTP_` 开头的变量，各提供商使用其自己的变量。服务器日志和 Admin Dashboard 会把设置了的其他变量标为未使用。

使用 Helm 时，在 values 的 `email` 下设置它们。为了不让密码或密钥出现在 Helm 随每个 release 保存的 values 中，请把它放进您自己的 Secret，并在 `email.existingSecret.name` 中指定该 Secret。Chart 从 `email.existingSecret.key` 中指定的键读取它，未指定时从以它命名的键读取：`smtpPassword`、`smtpOAuthClientSecret`、`sendgridApiKey`、`amazonSesSecretAccessKey`、`mailgunApiKey`、`postmarkServerToken` 或 `resendApiKey`。

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

Chart 会拒绝没有 `email.serverType` 的其他 `email` 值、缺少所需密码或密钥的设置、同时在 values 和 Secret 中给出的密码或密钥，以及设置不从中读取任何内容的 Secret。使用 Terraform 时，在 `helm_release` 上设置相同的值，并将密码或密钥作为敏感值。

使用 Docker Compose 时，在 `config.env` 中填写以 `GLOBAL_EMAIL_` 开头的设置项，然后运行 `npm run start` 重新创建容器。

OneUptime 在启动时读取这些变量。如果其中有错误，例如不是数字的端口或缺少密码，在修正之前服务器不会发送任何电子邮件；服务器日志、Admin Dashboard 的电子邮件设置和 `/admin/setup` 上的检查清单会指出是哪个变量。密码和密钥永远不会显示。要更改设置，请修改这些变量并重启 OneUptime：Admin Dashboard 不会更改它们。

## 查看服务器发送了什么

在自托管服务器上，Admin Dashboard 的 **设置 > 通知 > 电子邮件** 最下方是 **邮件日志** 卡片。它列出服务器通过自身设置发送的、不属于任何项目的每封邮件，例如密码重置、登录链接或邀请，以及它未能发送的每封邮件，包括项目的邮件：发给了谁、何时、是什么邮件，以及邮件服务的回复。

- 打开 **仅显示发送失败的邮件**，只查看没有发出的邮件。
- 项目已发出的邮件在该项目自己的日志中，不在这里。通过项目自有邮件服务器发送的邮件从不出现在这里。
- 日志从不保存邮件内容本身，因为密码重置或登录链接会让持有者直接进入。主题中的链接保存为 `[link]`。
- 只有主管理员可以查看。每封邮件保留 30 天。

## Read bounces and spam complaints

A mail service taking an email is not the email arriving: a mailbox deleted after its owner left bounces it later, and a subscriber who no longer wants status page emails marks one as spam. Point the server's mail service at OneUptime and it reads both:

- The email's row in its project's **Email Log** moves from **Success** to **Delivered**, **Bounced**, with what the recipient's mail server answered, or **Marked as Spam**.
- A bounced address joins **Addresses the mail server refused** on **Settings > Notifications > Emails**, and leaves it once an email to it is delivered.
- **OneUptime Health > Delivery** counts each bounce as an email that was not delivered, with its SMTP reply code.
- The **Bounces and Spam Complaints** card on **Settings > Notifications > Emails** shows the last 24 hours' bounce and complaint rates. OneUptime Health warns when the complaint rate passes 0.1% or the bounce rate reaches 5% (at least five bounces), the rates Amazon SES reviews an account at, and says to fix it at 0.5% and 10%, where SES may pause the account and every email fails.

Only the server's own mail service is read. An email sent through a project's own mail server, through Microsoft Graph, or before this was set up keeps **Success**. A soft bounce, such as a full mailbox, is not read: the mail service tries again.

To set it up, copy the mail service's address from **Event URLs** on the card, such as `https://oneuptime.example.com/api/notification/email/events/sendgrid`, then:

| Mail service | In the mail service | Save under **Edit Email Events** |
| --- | --- | --- |
| Amazon SES | Create an SNS topic, and send the identity's or configuration set's bounce, complaint and delivery notifications to it. Save its ARN here first, then subscribe the address to the topic over HTTPS: OneUptime confirms the subscription. | The topic's ARN, in **Amazon SNS Topic ARNs**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: the address as the Post URL, with Delivered, Bounced and Spam Reports, and **Signed Event Webhook Requests** on. | The **Verification Key** SendGrid shows. |
| Mailgun | **Sending > Webhooks**: the address for Delivered Messages, Permanent Failure and Spam Complaints. | The **HTTP webhook signing key**. |
| Postmark | The server's **Webhooks**: the address with a username and password of your own in it, such as `https://name:password@oneuptime.example.com/...`, for Delivery, Bounce and Spam Complaint. | The same username and password. |
| Resend | **Webhooks**: the address, for `email.delivered`, `email.bounced` and `email.complained`. | The webhook's **Signing Secret**, starting with `whsec_`. |

An event that is not signed with what you saved is refused, and so is every event of a mail service with nothing saved: the server's log says why, once a minute. Mailgun's signing key, Resend's signing secret and the Postmark password are stored encrypted. SendGrid's verification key is a public key, and a topic's ARN is not a secret.

## 在邮件或探测器停止时收到通知

当服务器的邮件停止工作、所有全局探测器都停止报告、某个全局探测器滞后（其监视器的检查或其网络设备的轮询频率低于设置），或 App 副本不再把工作分派给探测器（连续几分钟对大多数探测器的工作请求回复繁忙）时，OneUptime 会通知主管理员，恢复正常时再通知一次。探测器全是自定义探测器的服务器也会收到关于 App 副本的通知。在同一页面的 **故障通知** 卡片中选择通知发往何处：

- **推送到主管理员的设备** 会向主管理员登录了 OneUptime 应用的每台设备发送推送通知。在你关闭之前它一直开启。
- **发送短信到此号码** 会通过服务器自身的短信设置发送短信。
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

关于 App 副本的通知会列出它们的名称，说明它们拒绝向探测器分派工作已有多久，以及涉及多少个探测器。只有在半小时内没有任何副本拒绝时，才会通知它们重新分派工作，因此反复停止又恢复的副本只会通知一次。管理员仪表板中的 OneUptime 健康状况会在 **探测器工作分派** 下列出它们，并按你的时区和时间格式显示开始时间。

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **管理员通知电子邮件** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#诊断已断开的探测器).

The server's own SMS, phone calls, push notifications, WhatsApp and Telegram are told of too when they stop going out, never through the one that stopped. A message about SMS or calls gives Twilio's error code and what it means.

A backup that fails, or none made for a week, is told of too, as **Server Setup** in the Admin Dashboard says it, and so is anything else OneUptime Health finds to fix: once two checks have seen it, once a day while it stays, and once it is fixed, with how long it lasted. What a capacity email already told every master admin is not emailed to them again.

Under its choices, the card lists everything it tells, when it last did, and where its next message goes. It says how many devices push reaches, and warns when nobody would be told that email stopped. **Send Test** sends a test through every way chosen, and says what each did.

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered.

#### A webhook's events

Each event is a `POST` of JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

## 故障排查

测试邮件发送失败时会显示原因。对于其他邮件，请打开 **项目设置 > 通知 > 通知日志** 的 **电子邮件** 选项卡，然后在对应行上选择 **查看状态消息**。

:::details "Amazon SES needs a verified identity in …"
**发件人邮箱** 或其域名未在配置所设的区域中通过验证，或者账号处于 SES 沙箱中且收件人未经验证。请在该区域中进行验证，或申请生产访问权限。
:::

:::details "Amazon SES does not recognize the access key" 或 "did not accept the request's signature"
请检查 **访问密钥 ID**、该密钥在 IAM 中是否处于活动状态，以及 **私有访问密钥** 是否是与它一起创建的那个。服务器时钟不准时，签名也会被拒绝。
:::

:::details "The access key may not send with Amazon SES"
IAM 用户的策略不允许对您的身份执行 `ses:SendEmail`。请添加上面的策略。
:::

:::details "This server has no AWS credentials"
服务器使用其 IAM 角色登录，但 AWS 没有给它凭证。按照 [使用服务器的 IAM 角色登录](#使用服务器的-iam-角色登录) 所示以该角色运行它，然后重启 OneUptime 的 Pod 或任务：Pod 在启动时获取其角色的设置。在 Amazon EC2 上的 Docker 中，如果实例元数据的跃点限制过低，消息也会说明。
:::

:::details "This server's IAM role may not send with Amazon SES" 或 "did not let this server assume the role"
角色的策略不允许对您的身份执行 `ses:SendEmail`：请添加上面的策略。或者，在 Amazon EKS 上，角色的信任策略不允许您集群的 OIDC 提供商和 OneUptime 的服务账户执行 `sts:AssumeRoleWithWebIdentity`。
:::

:::details "This role lets OneUptime sign in without this config's external ID" 或 "This role is in this OneUptime's own AWS account"
正如[使用您的 AWS 账户中的 IAM 角色登录](#使用您的-aws-账户中的-iam-角色登录)所述，OneUptime 不会通过该角色发送。将配置的 **在 AWS 中设置角色** 中显示的 `sts:ExternalId` 条件添加到该角色的信任策略中，或在您自己的 AWS 账户中创建该角色，然后发送一封测试电子邮件。
:::

:::details "Mailgun has no domain … in its US region"
该域名不在配置发送到的区域中。请检查 **域名**；如果该域名是在 EU 区域创建的，请将 **区域** 设置为 `EU`。
:::

:::details "is not a confirmed sender signature in Postmark" 或 "is not a verified domain in Resend"
请在提供商的控制台中将 **发件人邮箱** 确认为发件人，或验证其域名。
:::

:::details "did not accept the API key" 或 "did not accept the server API token"
请检查配置中的密钥：SendGrid 的密钥需要 Mail Send 权限，Mailgun 的发送密钥只适用于其自身的域名，Postmark 需要服务器的令牌，Resend 的密钥需要发送权限。
:::

## 后续步骤

:::cards
- [SMTP](/docs/emails/smtp): 改为通过您自己的邮件服务器或 Microsoft 365 发送。
- [订阅者与公告](/docs/status-pages/subscribers): 使用项目的 SMTP 配置向状态页面订阅者发送邮件。
:::
