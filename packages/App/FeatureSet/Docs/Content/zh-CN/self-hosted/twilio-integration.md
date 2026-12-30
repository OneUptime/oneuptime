# Twilio 集成

自托管的 OneUptime 通过您自己的 Twilio 账户发送短信和语音警报，费用由您直接支付给 Twilio。Twilio 凭据保存在 OneUptime 的仪表板中，可以只用于一个项目，也可以用于整个安装。从代码部署的安装也可以改为通过环境变量设置整个安装的账户，由 Helm Chart 和 Docker Compose 传入：请参阅[通过环境变量设置整个安装的账户](#通过环境变量设置整个安装的账户)。

> [!NOTE]
> 一次旧的迁移曾导入 `TWILIO_ACCOUNT_SID`、`TWILIO_AUTH_TOKEN` 和 `TWILIO_PHONE_NUMBER`；修改这些变量并不能更新现有安装的凭据。下文的 `GLOBAL_TWILIO_` 变量可以。

:::cards
- [准备 Twilio 账户](#1-准备-twilio-账户): 凭据、电话号码和账户的限制。
- [保存凭据](#2-在-oneuptime-中保存凭据): 为一个项目保存，或为整个安装保存。
- [配置网络访问](#3-配置网络访问): Twilio 需要在何时访问您服务器上的哪些路径。
- [验证电话号码](#5-验证团队成员的电话号码): 团队成员的号码如何验证。
:::

## 1. 准备 Twilio 账户

:::steps
### 复制凭据

打开 [Twilio Console](https://console.twilio.com/)，复制您的 **Account SID** 和 **Auth Token**。

### 获取电话号码

获取一个具备所需短信和/或语音能力的 Twilio 电话号码；Twilio Console 会显示每个号码能做什么。发送方和接收方号码都使用包含国家代码的 E.164 格式。如果没有一个号码能同时支持两者，就分别获取一个用于通话、一个用于短信的号码：参见 [为通话和短信使用不同号码](#为通话和短信使用不同号码)。

### 检查账户限制

检查账户余额、目的地国家权限以及适用的发送方注册要求。试用账户在接收方、地区等方面有限制，可能导致 OneUptime 的真实警报无法送达；测试前请阅读 [Twilio 关于账户和试用的文档](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account)。生产环境请使用已升级的账户。
:::

## 2. 在 OneUptime 中保存凭据

为一个项目保存凭据，或为整个安装保存一次：

| | 项目配置 | 整个安装的配置 |
| --- | --- | --- |
| 位置 | **项目设置 > 通知 > 通知渠道** 中 **更多设置** 里的 **Twilio 配置** 卡片 | **Admin Dashboard > 设置 > 通话和短信** |
| 谁可以设置 | **项目所有者**、**项目管理员**，或自定义角色中的 **Create Call and SMS** | 主管理员 |
| 谁可以读取其 Auth Token | **项目所有者**、**项目管理员**，或自定义角色中的 **Read Call and SMS**。其他能查看该配置的人可以看到其余部分，令牌以加密形式存储 | 主管理员 |
| 用于 | 作为短信的项目默认配置期间发给项目成员的短信、作为通话的项目默认配置期间打给他们的电话、分配给它的状态页面，以及使用它的来电策略 | 发给任何没有相应默认配置的项目成员的短信和电话 |

添加项目配置：

:::steps
1. 前往 **项目设置 > 通知 > 通知渠道**，展开 **更多设置**。
2. 在 **Twilio 配置** 中选择 **创建 Twilio 配置**。
3. 输入名称，并在 **此账户用于** 中选择该账户发送的内容：**通话和短信**、**仅短信** 或 **仅通话**。然后输入 **Twilio 账户 SID**、**Twilio 身份验证令牌**，以及所选用途需要的号码：通话需要 **Twilio 主电话号码**，**仅短信** 需要 **Twilio 短信电话号码**。如有需要，在 **更多字段** 中为其他国家输入以逗号分隔的 **Twilio 备用电话号码**；如果您的号码无法发送短信，再输入 **Twilio 短信电话号码**。
4. 项目的第一个配置会默认打开 **设为项目默认**，因此发给项目成员的短信和电话（包括值班通知）在保存后立即通过它发送。如果这个账户只用于状态页面或来电，请关闭它。之后添加的配置开关默认关闭：打开开关，或在该配置行的菜单中选择 **设为项目默认**，即可把这些消息转到它上面。省略 `isProjectDefault` 的 API 请求也按同样方式处理。对于只会接管短信或只会接管电话的配置，菜单会注明是哪一种： **设为短信的项目默认** 或 **设为呼叫的项目默认**。
5. 保存。一个项目有一个短信默认配置和一个呼叫默认配置，因此选择了 **仅短信** 的配置和选择了 **仅通话** 的配置可以同时作为默认配置：参见 [仅用于短信或仅用于通话的账户](#仅用于短信或仅用于通话的账户)。状态页面使用明确分配给各个状态页面的配置。

> [!IMPORTANT]
> **SMS** 和 **语音电话** 在每个项目中默认关闭，打开之前，项目中的任何人都无法为它们添加电话号码。项目所有者、**账单管理员** 或拥有 **Manage Billing** 权限的人可以在同一页面的 **通知渠道** 卡片中打开它们。
:::

如果要设置整个安装的默认配置，管理员可以改为打开 **Admin Dashboard > 设置 > 通话和短信**，选择该账户发送的内容，编辑 Twilio 凭据和电话号码并保存。当成员所在的项目没有默认配置时，发给他们的通知会使用这个全局配置。请对 Auth Token 保密。

### 通过环境变量设置整个安装的账户

新的安装可以一启动就发送短信、拨打电话，无需手动设置：通过环境变量设置整个安装的账户，可以来自 Terraform 或任何部署 OneUptime 的工具。一旦设置了 `GLOBAL_TWILIO_ACCOUNT_SID`，账户就是这些变量所描述的账户。**Admin Dashboard > 设置 > 通话和短信** 中保存的账户不再使用，该页面以只读方式显示此账户，每个字段旁注明设置它的变量。如果要改为在 Admin Dashboard 中设置账户，请将 `GLOBAL_TWILIO_ACCOUNT_SID` 留空。项目配置不受影响。

| 变量 | Helm 值 | 内容 |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID。只有设置了它，OneUptime 才会读取其他变量 |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`，或在 `twilio.existingSecret.name` 中指定的 Secret | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms`（为空时也是如此）、`sms-only` 或 `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | 拨出电话所用的号码，包含国家代码。`sms-only` 不需要 |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | 可选，以逗号分隔：对其所在国家的接收者，用这些号码代替主号码 |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | 发送每条短信所用的号码，以逗号分隔。`sms-only` 必填 |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | 可选：通话使用的语音，为 [通话使用的语音](#通话使用的语音) 中的语音之一。无论是否设置了 `GLOBAL_TWILIO_ACCOUNT_SID` 都会读取它；只要设置了它，Admin Dashboard 中的 **通话语音** 就会以只读方式显示它 |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | 可选：`true` 或 `false`，即每个项目是否自行选择语音，见 [自选语音的项目](#自选语音的项目)。无论是否设置了 `GLOBAL_TWILIO_ACCOUNT_SID` 都会读取它；只要设置了它，Admin Dashboard 中的 **允许项目选择其通话语音** 就会显示为锁定 |

使用 Helm 时，在 values 的 `twilio` 下设置它们。为了不让 auth token 出现在 Helm 随每个 release 保存的 values 中，请把它放进您自己的 Secret，并在 `twilio.existingSecret.name` 中指定该 Secret：

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

在 values 文件中给电话号码加上引号，并用 `--set-string` 而不是 `--set` 传入：不加引号时，`+14155550100` 是一个数字，Chart 会拒绝它。Chart 还会拒绝没有 `twilio.accountSid` 的其他 `twilio` 值（`twilio.callVoice` 和 `twilio.letProjectsChooseCallVoice` 除外，无论由谁设置账户，它们都会生效）、没有 auth token 的 Account SID、同时在 `twilio.authToken` 和 Secret 中给出的 auth token、不是这些语音之一的 `twilio.callVoice`，以及既不是 `true` 也不是 `false` 的 `twilio.letProjectsChooseCallVoice`。使用 Terraform 时，在 `helm_release` 上设置相同的值，并将 auth token 作为敏感值。

使用 Docker Compose 时，在 `config.env` 中填写以 `GLOBAL_TWILIO_` 开头的设置项，然后运行 `npm run start` 重新创建容器。

OneUptime 在启动时读取这些变量。如果其中有错误，例如 OneUptime 无法识别的电话号码或缺少 auth token，在修正之前该账户不会发送短信，也不会拨打电话；服务器日志、**Admin Dashboard > 设置 > 通话和短信** 和 `/admin/setup` 上的检查清单会指出是哪个变量。如果 `GLOBAL_TWILIO_CALL_VOICE` 指定的不是 OneUptime 提供的语音，也不会阻止任何电话：在修正之前，通话使用账户的默认语音，上述三处也会指出它。如果 `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` 既不是 `true` 也不是 `false`，在修正之前任何项目都无法选择语音，上述三处同样会指出它。auth token 永远不会显示。要更改账户，请修改这些变量并重启 OneUptime：Admin Dashboard 不会更改它。

### 使用 Terraform 管理项目配置

项目配置也是 [Terraform 提供程序](/docs/terraform/index) 的 `oneuptime_call_and_sms_config` 资源，同名的数据源可以读取它。Auth Token 是敏感值，因此计划、日志和输出中从不显示它。请通过敏感变量传入：

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **项目默认配置。** 只有设置 `is_project_default = true`，Terraform 才会把配置设为项目默认配置。省略时 Terraform 会发送 `false`，因此与控制台中不同，项目的第一个配置不会成为默认配置。每种消息只在一个配置上设置它：如果 `used_for` 相同的两个配置都设置了它，它们会在每次 apply 时互相夺走默认配置。`is_project_default_for_sms` 和 `is_project_default_for_calls` 由 OneUptime 设置，Terraform 只读取它们。
- **电话号码。** 每个号码都要写上 `+` 和国家代码。数字之间可以有空格、连字符、句点或括号：OneUptime 会把 `+1 415 555 0100` 存为 `+14155550100`，而 Terraform 会将其视为您写的号码，因此 plan 不会显示任何更改。
- **API 密钥。** Terraform 使用的密钥除了能创建和编辑配置外，还必须能读取 Auth Token：**项目所有者**、**项目管理员**，或自定义角色中的 **Read Call and SMS**。如果密钥不能读取，读取配置会失败，错误会说明谁可以读取该令牌。
- **引用。** 状态页的 `call_sms_config_id` 和来电策略的 `project_call_sms_config_id` 取配置的 `id`。

### 为通话和短信使用不同号码

Twilio 号码可以同时拨打电话和发送短信，也可以只支持其中一种；在某些国家，没有一个号码能同时支持两者：国内号码可能仅支持语音，而短信需要手机号码。无论是项目的配置还是整个安装的配置，都可以在 **更多字段** 中列出用于短信的号码：

| 字段 | 从该号码发出的内容 |
| --- | --- |
| **Twilio 主电话号码** | 通话；未列出短信号码时也包括短信 |
| **Twilio 备用电话号码** | 发往各号码所在国家收件人的通话；未列出短信号码时也包括短信 |
| **Twilio 短信电话号码** | 列出后的每条短信：从收件人所在国家的号码发出，没有则从第一个号码发出 |

如果您的号码只能拨打电话，请保留它作为 **Twilio 主电话号码**，并将能发送短信的号码（例如手机号码）填入 **Twilio 短信电话号码**。配置一旦列出短信号码，就不会再从其他号码发送短信，因此请列出所有应发送短信的号码。

没有短信号码的配置仍会从与通话相同的号码发送短信。**发送测试短信** 和 **发送测试呼叫** 会从同一收件人的真实短信或通话所用的号码发出。如果 Twilio 以错误 21606 拒绝短信，说明该号码无法发送短信：请在 **Twilio 短信电话号码** 中添加一个可以发送短信的号码。

> [!NOTE]
> 哪些号码可以发送短信、发送方是否需要先注册，因国家而异：在要求注册的国家，从未注册号码发送的短信可能会被拦截或标记为垃圾短信。在依赖某个号码之前，请针对您要发送到的每个国家查看 [Twilio 短信指南](https://www.twilio.com/en-us/guidelines/sms)。

### 仅用于短信或仅用于通话的账户

只用于短信或只用于通话的账户，不需要为另一项提供号码。在 **此账户用于** 中选择相应用途后，表单只会要求该选择需要的号码：

| 选择 | 需要的号码 | 从不发送 |
| --- | --- | --- |
| **通话和短信** | **Twilio 主电话号码** | 无 |
| **仅短信** | **Twilio 短信电话号码** | 通话 |
| **仅通话** | **Twilio 主电话号码** | 短信 |

一个项目有短信默认配置和呼叫默认配置，配置会成为其所发送内容的默认配置。在配置的行菜单中，**设为短信的项目默认** 或 **设为呼叫的项目默认** 会让它成为其所发送内容的默认配置，另一个默认配置保持不变，因此选择了 **仅短信** 的配置和选择了 **仅通话** 的配置可以同时作为默认配置。选择了 **通话和短信** 的配置会同时承担两者。**项目默认值** 列显示每个配置是哪种内容的默认配置，行菜单中的 **不再用作项目默认** 可以取消这一点。

没有任何默认配置发送的内容，会像没有配置时一样发出：当唯一的默认配置选择了 **仅短信** 时，打给项目成员的电话会通过整个安装的配置发出。如果没有任何配置能发送某条消息，该消息的日志会说明项目的配置不用于此类消息，以及谁可以更改这一点。

状态页只提供发送短信的配置，**发送测试短信** 和 **发送测试呼叫** 也只针对配置所发送的内容显示。所有现有配置都和以前一样用于 **通话和短信**。在 API 和 Terraform 中，这个选择是 `usedFor` 字段，缺少所选用途所需号码的配置会被拒绝。

### 通话使用的语音

通话使用您的 Twilio 账户默认的语音：Twilio 免费的 Basic 语音，除非您在 Twilio Console 中选择了其他语音。Twilio 表示其 Basic 语音不适合用于生产环境，因此每个账户都可以改用下列神经语音之一。整个安装的账户在 **Admin Dashboard > 设置 > 通话和短信** 中的 **通话语音** 卡片里选择，项目配置则在 **更多字段** 中的 **通话语音** 里选择。如果要通过代码设置整个安装的账户的语音，请使用 `GLOBAL_TWILIO_CALL_VOICE`（使用 Helm 时为 `twilio.callVoice`）：请参阅 [通过环境变量设置整个安装的账户](#通过环境变量设置整个安装的账户)。

| 语音 | 提供商 | 听起来 |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | 美式英语，女声 |
| `Polly.Matthew-Neural` | Amazon Polly | 美式英语，男声 |
| `Polly.Amy-Neural` | Amazon Polly | 英式英语，女声 |
| `Polly.Brian-Neural` | Amazon Polly | 英式英语，男声 |
| `Google.en-US-Neural2-F` | Google | 美式英语，女声 |
| `Google.en-US-Neural2-J` | Google | 美式英语，男声 |

通过该账户拨出的每通电话都使用这个语音：值班呼叫和对您所按按键的回应、留在语音信箱中的留言、验证码、**发送测试呼叫**，以及来电策略的问候语。使用这些语音时，像 `INC-42` 这样的编号会通过 SSML 逐个拼读，比其他语音读出的以空格分隔的字母听起来更自然。Twilio 向拨打电话的账户收取这些语音的费用：2026 年 11 月为每 100 个字符 $0.0032，无论哪种语言，一通呼叫电话都不到 3 美分。请参阅 [Twilio 语音价格](https://www.twilio.com/en-us/voice/pricing/us)。将 **通话语音** 留空即可保留账户的默认语音。在 API 和 Terraform 中，语音是 `twilioCallVoice` 字段，不在表中的语音会被拒绝。

#### 其他语言的电话

当账户使用上面的某个语音时，打给以其他语言使用 OneUptime 的人的值班呼叫电话会使用该语言：电话的内容以该语言撰写，并由该语言的语音说出；账户的语音是女声时用女声，是男声时用男声。提示按键的语句、未按任何键时重复的详情、对按错键的回应以及对各按键的回应都使用该语言，按键仍为 1 和 2。所用语音如下，选自 Twilio 的神经语音列表，于 2026 年 11 月 27 日核对；费用与上面的语音相同：

| 语言 | 女声 | 男声 |
| --- | --- | --- |
| 德语 | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| 法语 | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| 西班牙语 | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| 意大利语 | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| 葡萄牙语 | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| 荷兰语 | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| 丹麦语 | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| 挪威语 | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| 瑞典语 | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| 俄语 | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| 日语 | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| 韩语 | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| 简体中文 | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| 繁体中文 | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| 印地语 | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| 阿拉伯语 | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| 波斯语 | 无：通话使用英语 | 无：通话使用英语 |

Amazon Polly 和 Google 都没有波斯语语音，因此打给以波斯语使用 OneUptime 的人的电话使用英语；通过保留默认语音的账户拨出的每通电话也是如此，因为默认语音只会说英语。通话日志会以电话所用的语言保留电话所说的内容。验证电话号码的电话也使用号码所属之人的语言：它会把验证码逐位读出，数字之间有停顿，共读三遍。**发送测试呼叫** 和 **Admin Dashboard > 设置 > 通话和短信** 中的测试电话也是如此，使用发送者的语言。来电策略的问候语使用其团队所标明的编写语言，由该语言中与账户语音同类的语音说出：请参阅 [使用您的语言的消息](/docs/on-call/incoming-call-policy#使用您的语言的消息)。通过您自己的 [短信和电话网关](/docs/self-hosted/sms-and-call-gateway)，电话会同时获得英语和对方语言（包括波斯语）的内容，并由您的网关选择语音。

#### 自选语音的项目

在自托管安装中，主管理员可以让每个项目自行选择经由整个安装的账户拨出的通话的语音：在 **Admin Dashboard > 设置 > 通话和短信** 的 **项目通话语音** 卡片中打开 **允许项目选择其通话语音**。之后，**项目所有者** 或 **项目管理员** 在 **项目设置 > 通知 > 通知渠道** 的 **更多设置** 中的 **通话语音** 卡片里选择语音，未选择语音的项目使用安装的语音。Twilio 会向整个安装的账户收取每个项目的语音费用，因此该开关默认关闭，关闭它会让所有项目重新使用安装的语音。OneUptime Cloud 不提供此功能：请使用您自己的项目配置选择语音。在 API 中，语音是项目的 `callVoice` 字段，开关关闭时会被拒绝。要通过代码设置该开关，请将 `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`（使用 Helm 时为 `twilio.letProjectsChooseCallVoice`）设为 `true` 或 `false`：只要设置了它，该开关就会显示为锁定并附上变量名，且只能在那里更改。

### 值班电话的语音信箱

对 Twilio 来说，语音信箱接听的电话和有人接听的电话一样，都算已接听。因此每个值班电话都会在后台通过[答录机检测](https://www.twilio.com/docs/voice/answering-machine-detection)询问 Twilio 接听的是人还是语音信箱：接起电话的人会立即听到呼叫内容。语音信箱接听的电话算作未接听，和一直响铃无人接的电话一样，呼叫会像未接来电那样继续。问候语一结束，OneUptime 就会留下一段简短留言，内容是电话所说的话。通话日志会说明是否留下了留言，事件的 Feed 也会说明："Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio 会对其检测的每个已接听电话收取答录机检测费用，由拨打电话的账户支付：整个安装的账户，或项目自己的配置。所有项目默认开启此功能。要关闭它，请在 **项目设置 > 通知 > 通知渠道** 的 **更多设置** 中关闭 **值班电话的语音信箱** ：语音信箱接听的电话随后会像以前一样算作已接听。 **发送测试呼叫** 和来电从不检测。与通话结果一样，它需要 Twilio 能访问你的服务器：请参阅下一节。

## 3. 配置网络访问

仅有出站访问即可发送。投递状态更新、通话结果、按键确认和来电则需要 Twilio 能访问您的服务器。

```mermaid title="出站发送，入站回调"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as 响应者的电话
    O->>T: 发送短信或发起通话
    T->>P: 短信或语音电话
    T-->>O: 短信投递状态回调
    P->>T: 按 1 确认
    T-->>O: 按键输入回调
```

私有部署需要 DNS 解析，以及通过 TCP 443 访问 Twilio 的出站 HTTPS，才能提交短信和电话。由于 Twilio 的 API 地址是动态的，Twilio 建议允许到 `*.twilio.com` 的出站 HTTPS；请参阅 [Twilio IP 地址](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses)。请将其应用到 OneUptime 应用工作负载的出站流量上，包括 Kubernetes NetworkPolicy 和外部防火墙。

是否需要入站访问取决于功能：

| 功能 | Twilio 是否需要访问 OneUptime？ |
| --- | --- |
| 提交短信 | 否。不过投递状态更新需要回调。 |
| 简单的测试语音电话 | 否。OneUptime 在出站 API 请求中附带语音指令。 |
| 了解值班电话是否被接听 | 是。Twilio 会报告每通电话的结束方式，以及接听的是人还是语音信箱，事件的 Feed 因此能写出有人未接听。没有它，电话也会照常拨出。 |
| 按 1 确认值班警报 | 是。Twilio 把按键输入提交给 OneUptime。 |
| 来电策略 | 是。Twilio 请求通话指令并报告拨号结果。 |

以下是经过 OneUptime Nginx 网关的外部路径。占位符因通知而异：

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | 短信投递状态 |
| POST | `/notification/call/status-callback/:callLogId/:token` | 通话结果 |
| POST | `/notification/call/amd-callback/:callLogId/:token` | 值班电话是由人还是语音信箱接听 |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | 按键确认 |
| POST | `/notification/incoming-call/voice` | 可选：来电指令 |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | 可选：来电路由结果 |
| POST | `/notification/incoming-call/ended` | 可选：来电结束 |

OneUptime 会自动生成短信、通话结果和确认的 URL。不要用固定的 webhook URL 替换其中的令牌。来电请按照[来电策略](/docs/on-call/incoming-call-policy)操作，关联号码时会为该号码配置 webhook。

Twilio 要求 [webhook URL 可被公开访问](https://www.twilio.com/docs/usage/webhooks/webhooks-overview)。请使用公开受信任的 TLS 证书，并在经过代理时保留原始的主机、协议、路径、查询参数、请求体和 `X-Twilio-Signature` 请求头。表中的每个回调都会验证 Twilio 签名，签名由发送该短信或拨出该电话的 Twilio 账号的 Auth Token 生成，即项目的 Twilio 配置或整个安装的账号。短信投递、通话结果和语音信箱回调还会验证其 URL 中的令牌，按键确认还会验证其查询中签名的令牌：签名表明请求来自 Twilio，令牌则说明请求涉及哪条短信或哪通电话。签名不匹配的回调会以 403 被拒绝，不会更改任何内容。不要在共享日志或截图中暴露令牌。请参阅 [Twilio webhook 安全](https://www.twilio.com/docs/usage/webhooks/webhooks-security)。

> [!IMPORTANT]
> Twilio 会对它调用的确切 URL 及其发送的每个参数签名，因此 OneUptime 会拒绝途中被代理修改过的回调，短信投递状态、通话结果和按键确认也会随之停止更新。请检查 Twilio 与 OneUptime 之间的每个代理都原样转发路径、查询字符串、请求体和 `X-Twilio-Signature` 请求头，且不进行重定向。OneUptime 会用 `HOST` 和 `HTTP_PROTOCOL` 生成的 URL，以及请求的 `Host`、`X-Forwarded-Host` 和 `X-Forwarded-Proto` 请求头所指明的 URL 来验证签名，因此只要其中一个是 Twilio 调用的公开 URL 即可。拒绝回调时，服务器日志中会有一行消息以 `Twilio callback refused` 开头的记录说明原因，其中不包含令牌或 Auth Token；除非关闭了日志，否则在任何日志级别下都会记录。每种回调每分钟最多记录一行，并附上该种回调被拒绝的次数，因此破坏所有回调的代理不会刷屏日志。

Admin Dashboard 中的 OneUptime 健康状况会说明 Twilio 的回调何时被拒绝或没有到达，doctor 也会说明。“Twilio 回调被拒绝”针对 OneUptime 在最近一天内拒绝的每种回调各产生一个发现：按键、通话状态、答录机报告或短信投递状态。它会说明被拒绝了多少次、最后一次是什么时候以及原因，其中不包含令牌或 Auth Token，并在最后一次拒绝一天后清除：之后接受了同种回调也不会清除它，因为一个项目的回调仍可能被拒绝，而其他项目的回调可以通过。“Twilio 回调没有到达此服务器”说明最近一天内通过 Twilio 发送的短信和电话中，有 10 条或更多已等待其状态超过 30 分钟，并且在其中最新的一条发出之后没有任何回调到达：短信一直处于“发送中”，电话一直处于“呼叫中”。回调重新到达后它就会清除。两者都是警告；当值班电话通过 Twilio 拨出时，它们是需要修复的问题，因为此时按 1 确认的功能无法使用。被拒绝的按键始终是需要修复的问题：那是某位响应人在确认。被拒绝的回调意味着有代理修改了它们，或者如上面的说明所述，主机、协议或 Auth Token 在发送和回调之间发生了变化。始终没有到达的回调意味着 Twilio 无法访问服务器：请按下一节所示发布它。支持包中保存了每种回调的计数，以及仍在等待的短信和电话的数量。

### 从私有部署发布回调

:::steps
1. 为您的 OneUptime 主机名（例如 `oneuptime.example.com`）发布 DNS，指向面向互联网的反向代理或负载均衡器。允许入站 TCP 443，并配置带完整证书链的公开受信任证书。私有 IP、仅内部可用的 DNS 或管理员的 VPN 连接都无法让 Twilio 连通。
2. 为该网关提供一条通往 OneUptime 私有 ingress 的网络路由，可以直连，也可以经过您自己的站点到站点 VPN 或专用链路。放行上游服务端口。Kubernetes `ClusterIP` 服务需要一个可访问的 ingress，或从网关出发的其他路由。数据库和其他内部服务保持私有。
3. 只发布上表中您用到的回调路径。通过 OneUptime 的 Nginx 网关转发它们，该网关把外部的 `/notification` 前缀映射到应用。按键确认的路由保留 `/api`。保留 HTTP 方法和请求数据；不要重定向到其他 URL。保留公开的 `Host`，并在代理上为公开主机和 HTTPS 协议设置受信任的转发请求头。
4. 让这些路由免于浏览器 SSO、CAPTCHA 和代理登录页面。保持 OneUptime 的回调认证开启。只允许网关和经授权的内部客户端访问私有源站。
5. 在 Docker Compose 的 `config.env` 中设置 `HOST=oneuptime.example.com` 和 `HTTP_PROTOCOL=https`，或在 Helm values 中设置 `host: oneuptime.example.com` 和 `httpProtocol: https`。应用部署变更并等待应用重启。这些设置只生成 URL，不会创建 DNS、证书或防火墙规则。OneUptime 没有单独的 Twilio 回调主机名设置。如果主机名发生变化，也要更新现有 Twilio 电话号码的 webhook。
:::

仪表板可以继续留在私有 ingress 上：使用拆分 DNS 时，员工通过公司网络或 VPN 把同一主机名解析到该 ingress，而 Twilio 将其解析到网关。两条路径上都要提供对该主机名有效的证书。OneUptime 的[私有网络访问设置](/docs/self-hosted/private-network-access)管理发往内部服务的出站请求；`ALLOW_PRIVATE_NETWORK_WEBHOOKS` 不会发布入站端点。

### IP 限制与没有入站访问的部署

Twilio 普通 webhook 的来源地址会变化，因此不要把 SIP 或媒体 IP 范围用作回调的允许列表。符合条件的 Twilio 版本提供 [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy)。请确认您的版本是否符合条件以及支持哪些产品，并用 Twilio 当前公布的地址范围配置防火墙；即使使用它，也要继续验证回调。

> [!WARNING]
> 如果策略禁止入站连接，提交短信和简单的内联语音播放可以通过出站 HTTPS 工作。短信投递更新、通话结果、按键确认和来电路由在回调不可访问时无法工作。完全断网的安装无法使用 Twilio。

开发时，Twilio 的 [webhook 测试指南](https://www.twilio.com/docs/usage/webhooks/webhook-testing)介绍了如何使用公共隧道：把它转发到只允许所需路由的代理，按上述方式配置得到的主机名，测试后停止隧道。隧道同样会开放入站访问。

## 4. 分别测试发送和回调

:::steps
1. 在公司网络和 VPN 之外，确认回调主机名解析到公共网关并提供有效的 TLS 证书。浏览器发起的 GET 无法测试这些 POST 回调。
2. 在项目的 Twilio 配置上使用 **发送测试短信** 和 **发送测试呼叫**，并在目标电话上确认收到。两者都需要添加 Twilio 配置的权限：**项目所有者**、**项目管理员**，或自定义角色中的 **Create Call and SMS** 和 **Read Call and SMS**。一个人每小时可以发送 20 次测试，包括测试呼叫。
3. 为用户配置已验证的短信或电话联系方式和通知规则，然后触发一次受控的值班警报。按 1，并在 OneUptime 中确认已被确认。如果您使用来电策略，请拨打配置的号码，并检查其路由和通话日志。
4. 在 OneUptime 的[通知日志](/docs/notifications/notification-logs)和 Twilio 的消息日志中确认短信的投递状态。发送被接受并不代表已送达；[Twilio 会通过回调报告之后的状态变化](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status)。
:::

对于整个安装的账号，Admin Dashboard 的“服务器设置”页面上的测试短信最多会等待 20 秒，等 Twilio 说明短信的最终结果。它会说明短信已送达，或者未送达及其原因：例如发送号码没有注册 A2P 10DLC（美国运营商要求注册）时的 Twilio 错误 30034。如果 Twilio 在这段时间内没有任何说明，它会像以前一样说明 Twilio 已接受该短信。

Admin Dashboard 还会跟踪 Twilio 的回调对整个安装账号的短信和电话在被 Twilio 接受之后的说明。当一小时内有五条短信因发送号码或账号的原因（例如 30034）最终未送达，或者发往三个或更多号码的短信在原因不明的情况下最终未送达时，它会显示短信发送失败。原因会给出 Twilio 的错误代码及其含义：对于 30034，请在 Twilio Console 中为发送号码注册 A2P 10DLC。单个关机或无法接收短信的手机不计在内。一旦从该号码发出的短信被送达，短信就会重新显示为正常：Twilio 持续接受短信并不会结束这一状态。如果是目的地的运营商拒绝了它们（例如 30034），送达的短信必须发往国家/地区代码相同的号码，例如美国和加拿大的 +1：送达其他国家/地区的短信不会结束这一状态。通过项目自己的 Twilio 配置发送的短信和电话从不改变 Admin Dashboard 的显示。OneUptime 还会每天一次、并在保存设置后五分钟内，从 Twilio 读取整个安装的账号，不发送任何内容。当 Twilio 拒绝其 Account SID 和 Auth Token（Twilio 错误 20003），或说明账号已被暂停或关闭时，短信和电话会以 Twilio 的原话显示为失败，直到之后的某次检查或短信成功；“服务器设置”页面会说明凭据上次检查的时间。

| 症状 | 排查位置 |
| --- | --- |
| 什么都没有发出 | 凭据、号码的能力、账户限制和出站连接。 |
| Twilio 以错误 21606 拒绝短信 | 该号码无法发送短信。请在 **Twilio 短信电话号码** 中添加一个可以发送短信的号码：参见 [为通话和短信使用不同号码](#为通话和短信使用不同号码)。 |
| 通话或短信通过项目以外的账户发出 | 没有配置是它们的项目默认配置：**项目默认值** 列显示每个配置是哪种内容的默认配置。参见 [仅用于短信或仅用于通话的账户](#仅用于短信或仅用于通话的账户)。 |
| 短信或电话已送达，但状态或确认没有更新 | 回调 URL 和公共 ingress 的日志。Twilio 的 [HTTP 获取失败指南](https://www.twilio.com/docs/api/errors/11200)可以帮助诊断无法访问的回调、TLS 问题和 HTTP 错误。403 表示 OneUptime 拒绝了该回调：服务器日志会在消息以 `Twilio callback refused` 开头的一行中说明原因，每种回调每分钟最多一行。Admin Dashboard 中的 OneUptime 健康状况会说明回调何时被拒绝或没有到达。 |

仅凭测试电话成功，并不能证明回调可以访问。

### 项目的配置停止发送时

发给项目成员的短信和电话会通过项目的默认配置发送，从不回退到整个安装的账号，因此如果某个配置的 Twilio 账号拒绝发送（例如在其 **Auth Token** 被轮换或账号被暂停之后），这些短信和电话就会停止。OneUptime 会记录通过每个项目配置发送的消息的结果，并在配置停止工作时说明：

- **Twilio 配置** 表的 **状态** 列会显示 **失败**、从何时开始，以及停止的是什么：短信、电话或两者。对于 OneUptime 已知的 Twilio 错误，它会说明错误的含义和处理方法，Twilio 的原话和错误代码在 **详情** 下。只有 **项目所有者**、**项目管理员** 或自定义角色中拥有 **Read Call and SMS** 的人才能看到此列。
- **配置健康** 会在 **呼叫无法送达** 下列出该配置，**打开 Twilio 配置** 会打开它的表。
- 每次配置开始失败时，项目所有者都会收到一封电子邮件。
- 说明呼叫能否通过短信或电话送达项目成员的面板（例如值班引导设置）会显示无法送达，在 OneUptime Cloud 上也是如此。

单个收件人被拒绝（例如号码不存在，Twilio 错误 21211）不能说明配置有问题，配置会保持原样。Twilio 要求放慢速度、Twilio 一侧出错，或 Twilio 完全没有应答时，只有持续 15 分钟后才会将配置标记为失败。下一条通过它发出的短信或电话（包括测试）会清除所有这些状态，保存它的账号、Auth Token、号码或用途也会清除。

## 5. 验证团队成员的电话号码

为短信或电话添加电话号码时，系统会立即发送验证码，并打开验证对话框。对话框显示验证码的发送时间和有效期，并会按请求发送新的验证码，但每分钟最多一次。验证之前不需要重新发送任何内容。

无法发送验证码时，对话框会说明原因，而不是声称已经发送：例如，在项目默认配置或上述整个安装的配置存在之前，会提示没有设置 Twilio 账户。第一个验证码无法发送的号码不会被添加，表单会显示原因，例如 Twilio 拒绝了某个目的地国家。

为短信验证过的号码同时也为电话验证，无需第二个验证码。通过电话验证不会验证短信，因为能接听电话的号码（例如固定电话）不一定能接收短信。如果 Twilio 接受了一个始终没有送达的验证码，项目的短信日志会显示它的投递状态。

发送验证码的短信与电话一样，使用对方使用 OneUptime 的语言，验证码以普通数字放在末尾。无论哪种语言，它都只占一条短信：以拉丁字母书写的短信使用 GSM-7 字母表发送，因此会去掉少数重音符号，例如西班牙语的 ó；以其他文字书写的短信，例如俄语或日语，则使用 Unicode 发送。

主管理员可以让呼叫在号码主人验证之前，就送达 **项目所有者** 或 **项目管理员** 为队友添加的短信或通话号码：在 **Admin Dashboard > 设置 > 通话和短信** 的 **更多设置** 中的 **管理员添加号码验证** 卡片里打开 **允许在验证前呼叫管理员添加的电话号码**。之后添加这样的号码时不会发送验证码，该号码无需等待验证即可放入此人 如何联系我 页面的步骤中，并在此人验证之前标记为未验证：参见 [队友的规则](/docs/notifications/on-call-rules#队友的规则)。该开关默认关闭，关闭期间，呼叫只会送达主人已验证的号码。OneUptime Cloud 不提供此功能。

## 后续步骤

:::cards
- [来电策略](/docs/on-call/incoming-call-policy): 让来电者通过 Twilio 号码联系到您的值班工程师。
- [升级规则](/docs/on-call/escalation-rules): 决定每一级通过短信、电话或其他方式通知谁。
- [短信和电话网关](/docs/self-hosted/sms-and-call-gateway): 通过您自己的提供商而不是 Twilio 发送短信和拨打电话。
- [SMTP](/docs/emails/smtp): 也通过您自己的邮件服务器发送电子邮件。
- [私有网络访问](/docs/self-hosted/private-network-access): 让工作流和 webhook 能访问内部工具。
- [通知投递指标](/docs/self-hosted/notification-delivery-metrics): 衡量有多少短信和电话到达 Twilio 和手机。
:::
