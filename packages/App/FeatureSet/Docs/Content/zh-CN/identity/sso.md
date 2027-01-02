# SSO

单点登录（SSO）让项目中的人员通过组织的身份提供商（IdP），使用 SAML 2.0 或 OpenID Connect 登录 OneUptime。您可以在一个地方管理访问权限、密码和多因素认证，还可以要求项目中的所有人都使用 SSO。

> [!NOTE]
> **版本：** SSO（包括“Require SSO to sign in”）属于 OneUptime 的所有版本：自托管部署在 Community Edition 中即可使用，无需许可证。在 OneUptime Cloud 上，**Scale** 及以上套餐可用。各版本包含哪些功能，请参阅 [企业版](/docs/self-hosted/enterprise)。

:::cards
- [设置 SAML 提供商](#设置-sso): 在 OneUptime 中创建它，并把两个 URL 交给您的 IdP。
- [身份提供商指南](#身份提供商指南): Keycloak、Microsoft Entra ID 和 Okta 的分步说明。
- [OpenID Connect](#openid-connect-oidc): 改为通过 OIDC 应用登录。
- [要求使用 SSO](#为项目要求使用-sso): 让 SSO 成为进入项目的唯一方式。
:::

## SAML 登录的工作原理

一个 SAML 提供商把一个项目连接到身份提供商中的一个应用。登录的人在 OneUptime 的 **使用 SSO 登录** 页面上选择项目，在您的 IdP 登录，然后以已登录状态返回。

```mermaid title="SAML 登录的步骤"
sequenceDiagram
    actor U as 用户
    participant O as OneUptime
    participant I as 身份提供商
    U->>O: 使用 SSO 登录，选择项目
    O->>I: 向登录 URL 发送 SAML 请求
    I->>U: 登录页面
    U->>I: 凭据和 MFA
    I->>O: 向 Reply URL<br/>发送已签名的断言
    Note over O: 检查签名和签发者，<br/>从 Name ID 读取电子邮件
    O->>U: 已登录到项目
```

OneUptime 只从您的 IdP 发送的断言中读取少量内容：

| 断言中的内容 | OneUptime 如何处理 |
| --- | --- |
| 签名 | 使用提供商的 **公开证书** 进行校验。响应必须已签名，且不得加密。 |
| Issuer | 必须与提供商的 **签发者** 完全一致。 |
| Audience | 必须是提供商的 **标识符（Entity ID）**。您的 IdP 为其他应用程序创建的响应会被拒绝。 |
| Recipient 和 Destination | 必须是提供商的 **回复 URL**，即响应被发送到的地址。 |
| `NotBefore` 和 `NotOnOrAfter` | 只有在它们允许的时间内，且不晚于签发后 10 分钟，响应才会被接受；并为不一致的时钟留有 3 分钟的余量。 |
| Name ID | 此人的电子邮件地址。必须是有效的电子邮件地址。 |
| 姓名属性 | 此人的姓名，在 OneUptime 创建其账号时使用：显示名称（`displayName` 或 `http://schemas.microsoft.com/identity/claims/displayname`），或者名字和姓氏（`firstName` 和 `lastName`，或者 Microsoft Entra ID 默认发送的 `givenname` 和 `surname` 声明）。可选。 |
| `http://schemas.microsoft.com/identity/claims/objectidentifier` | 此人的对象 ID，Microsoft Entra ID 默认会发送。通过该提供商的首次登录会把账号关联到此对象 ID；之后如果某次登录使用该账号的电子邮件地址，却带有另一个对象 ID，则会被拒绝。可选。 |

每个响应只能登录一次。再次发送的响应（例如登录后在浏览器中后退）会被拒绝：请重新登录。

首次登录的人会加入该提供商的 **团队**，这些团队决定了他们能做什么：请参阅 [SSO 用户的角色和团队](#sso-用户的角色和团队)。

> [!NOTE]
> 在 OneUptime Cloud 上，当某人首次通过项目的某个 SAML 或 OIDC 提供商登录该项目时，OneUptime 不会直接让其登录，而是通过电子邮件向其发送一个链接。此人打开链接，确认该提供商可以为其登录（如果使用双因素身份验证，还需要完成第二步），然后继续登录。该链接仅可使用一次，24 小时内有效。这对每个提供商只发生一次；当提供商的签发者、URL、证书、客户端 ID 或电子邮件声明发生变化，当此人通过电子邮件重置密码或启用双因素身份验证，以及当此人离开项目后又回来时，则会再次发生。您邀请的人如果其登录由 SSO 管理，那么无论是否已有 OneUptime 账号，只要没有使用双因素身份验证，都不会收到这样的邮件：只要在邀请所打开的页面上选择项目的某个提供商，就会直接登录，因为邀请中的链接已经证明该邮箱属于此人。自托管部署会直接让人登录。在 OneUptime Cloud 上，凡是没有直接完成的登录，无论该地址是否有账号，都会得到同样的回应：还没有账号的人也会收到这封邮件，并在确认时创建账号；被封禁的账号或 OneUptime 管理员则不会收到邮件。自托管部署则会用同一条消息拒绝这两种情况。在 OneUptime Cloud 上，唯一的例外是使用双因素身份验证、并且在 OneUptime 要求第二步之前就已确认某个提供商的人：系统会立即要求其输入一次代码，而不会发送邮件。

在无法发送邮件的自托管部署上，没有人确认过用密码创建的账号的地址，因此它可能是别人设置的。使用项目的 SSO 登录无法确定账号属于谁，因此不会删除任何内容。首次使用服务器自己的 [全局 SSO](/docs/identity/global-sso)、Google 或 Microsoft 登录时才能确定：OneUptime 随即删除该账号的密码、通行密钥、双因素身份验证和已连接的 MCP 客户端，并使其在其他所有地方退出登录。整个服务器要求使用 SSO 期间不会发生。由项目的 SSO 创建的账号在任何自托管部署上都按同样方式处理，此时邮件中的登录链接或密码重置链接也能确定账号属于谁。

在 OneUptime Cloud 上，通过 SSO 加入项目的人会占用一个席位，就像您邀请的人一样。如果您的套餐包含固定数量的席位且已全部占用，在有席位空出之前，新成员无法通过 SSO 加入。

## 设置 SSO

您需要添加 SSO 提供商的权限（**项目所有者**、**项目管理员** 或 **Create Project SSO**），在 OneUptime Cloud 上还需要 **Scale** 套餐。身份提供商一侧的设置请参阅 [身份提供商指南](#身份提供商指南)。

:::steps
1. **导航至项目设置**

   - 进入您的 OneUptime 项目
   - 导航至 **项目设置** > **安全** > **SSO**

2. **创建 SSO 配置**

   - 点击 **添加 SAML 提供商**
   - 输入 SSO 配置的 **名称**（例如 "Keycloak SAML" 或 "Okta SAML"）
   - 输入身份提供商的 **登录 URL**
   - 输入身份提供商的 **签发者**（实体 ID）
   - 粘贴身份提供商的 **公开证书**
   - 在 **登录** 步骤中，**团队** 默认是项目的成员团队：首次登录的人会加入这些团队。只接受您自己可以邀请他人加入的团队：授予的访问权限超出您自身权限的团队会在 **团队** 下方注明
   - 其余内容已在 **更多字段** 中填好：**签名方法**（`RSA-SHA256`）、**摘要方法**（`SHA256`）以及描述（“Sign in with”加名称）。这两个方法只是给您看的备注：每个响应都会说明自己的签名方式，OneUptime 会用证书核验它

3. **获取 OneUptime 的 SSO 元数据**
   - 保存后会打开 **SSO 配置** 对话框。也可以通过 **查看 SSO 配置** 按钮再次打开
   - 复制 **标识符（Entity ID）**，例如 `https://oneuptime.com/<project-id>/<provider-id>`，IdP 配置中需要它
   - 复制 **回复 URL（断言使用者服务 URL）**，例如 `https://oneuptime.com/identity/idp-login/<project-id>/<provider-id>`，IdP 配置中需要它
   - 新的提供商默认处于关闭状态。在 IdP 配置好这两个值后，请编辑该提供商并开启 **已启用**

4. **测试提供商**
   - 打开 **SSO 登录链接** 卡片中的链接，并在打开的页面上选择该提供商。您会被带到身份提供商的登录页面，然后以已登录状态返回 OneUptime
   - 确认可以正常使用后，您就可以为项目 [要求使用 SSO](#为项目要求使用-sso)
:::

## 身份提供商指南

选择您的身份提供商。每个指南都会获取 IdP 的值，在 OneUptime 中创建提供商，然后把 OneUptime 的 **标识符（Entity ID）** 和 **回复 URL** 交给 IdP。

:::tabs
@tab Keycloak
Keycloak 是一款流行的开源身份和访问管理解决方案。您需要一个带有 realm 的正在运行的 Keycloak 实例，以及 Keycloak 和 OneUptime 的管理员访问权限。

:::steps
1. **收集 realm 的值**

   - **登录 URL**：`https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml`
   - **签发者**：`https://<your-keycloak-domain>/auth/realms/<your-realm>`
   - **证书**：realm 的签名证书。打开 `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml/descriptor` 并复制 `X509Certificate` 的值，或者打开 **Realm settings** > **Keys**，点击 RS256 密钥的 **Certificate**

   Keycloak 17 及更高版本提供的这些 URL 不带 `/auth` 前缀。请把证书放在各自独立的行之间，如下所示：

   ```text
   -----BEGIN CERTIFICATE-----
   MIICnzCCAYcCBgFyPZ8QFzANBgkqhkiG.......
   -----END CERTIFICATE-----
   ```

2. **在 OneUptime 中创建提供商**

   前往 **项目设置** > **安全** > **SSO**，点击 **添加 SAML 提供商** 并填写：
   - **名称**：一个描述性的名称（例如 `my-project-oneuptime`）
   - **登录 URL** 和 **签发者**：上面的值
   - **公开证书**：证书，放在各自独立的 `BEGIN CERTIFICATE` 行和 `END CERTIFICATE` 行之间
   - **签名方法** 和 **摘要方法**：已在 **更多字段** 中设置好（`RSA-SHA256` 和 `SHA256`）

   保存，然后从打开的对话框中复制 **标识符（Entity ID）** 和 **回复 URL（断言使用者服务 URL）**。

3. **创建 Keycloak 客户端**

   在 Keycloak 中打开您 realm 的 **Clients**，创建一个客户端或编辑现有客户端：
   - **Client Protocol**（客户端类型）：`saml`
   - **Client ID**：OneUptime 的 **标识符（Entity ID）**
   - **Root URL** 和 **Valid Redirect URIs**：您的 OneUptime URL
   - **Assertion Consumer Service POST Binding URL**：OneUptime 的 **回复 URL（断言使用者服务 URL）**

4. **调整客户端设置**

   - 将 **Name ID Format** 设为 `email`，并开启 **Force Name ID Format**，使 Keycloak 始终以电子邮件作为 Name ID 发送
   - 在客户端的 **Keys** 选项卡上，关闭 **Client signature required**（位于 **Signing keys config** 中）：OneUptime 不会对其登录请求签名

5. **开启提供商并进行测试**

   在 OneUptime 中编辑提供商并开启 **已启用**，然后打开 **SSO 登录链接** 卡片中的链接并选择该提供商。您应当被带到 Keycloak 登录页面，然后返回 OneUptime。
:::
@tab Microsoft Entra ID
Microsoft Entra ID（原名 Azure AD / Active Directory）是 Microsoft 的云身份服务。您需要一个支持使用 SAML SSO 的企业应用程序的租户，以及 Entra ID 和 OneUptime 的管理员访问权限。在 OneUptime Cloud 上，如果 Microsoft Entra 应用程序库中列出了 OneUptime，请从那里添加：它自带 OneUptime 读取的声明，以及 OneUptime 各个 URL 的格式。

:::steps
1. **在 Entra ID 中创建企业应用程序**

   - 登录 [Microsoft Entra admin center](https://entra.microsoft.com)
   - 前往 **Identity** > **Applications** > **Enterprise applications**，点击 **+ New application**
   - 从应用程序库添加：搜索 OneUptime，选中它，然后点击 **Create**
   - 否则：点击 **+ Create your own application**，输入名称（例如 "OneUptime"），选择 **Integrate any other application you don't find in the gallery (Non-gallery)**，然后点击 **Create**

2. **复制 Entra ID 的 SAML 值**

   - 在应用程序中前往 **Single sign-on** 并选择 **SAML**
   - 在 **SAML Certificates** 中下载 **Certificate (Base64)**，用文本编辑器打开该文件并复制其内容
   - 在 **Set up OneUptime** 中复制 **Login URL** 和 **Microsoft Entra Identifier**（在较旧的租户中为 **Azure AD Identifier**）

3. **在 OneUptime 中创建提供商**

   前往 **项目设置** > **安全** > **SSO**，点击 **添加 SAML 提供商** 并填写：
   - **名称**：一个描述性的名称（例如 `Azure AD SAML`）
   - **登录 URL**：**Login URL**
   - **签发者**：**Microsoft Entra Identifier**
   - **公开证书**：Base64 证书，包括 `BEGIN CERTIFICATE` 行和 `END CERTIFICATE` 行
   - **签名方法** 和 **摘要方法**：已在 **更多字段** 中设置好（`RSA-SHA256` 和 `SHA256`）

   保存，然后从打开的对话框中复制 **标识符（Entity ID）** 和 **回复 URL（断言使用者服务 URL）**。

4. **把 OneUptime 的 URL 交给 Entra ID**

   在 **Basic SAML Configuration** 中点击 **Edit** 并设置：
   - **Identifier (Entity ID)**：OneUptime 的 **标识符（Entity ID）**
   - **Reply URL (Assertion Consumer Service URL)**：OneUptime 的 **回复 URL**

   点击 **Save**。

5. **以 Name ID 发送电子邮件**

   在 **Attributes & Claims** 中点击 **Edit**。从应用程序库添加的应用程序已经设置好以下各项，请检查一遍：
   - 将 **Unique User Identifier (Name ID)** 设为用户的电子邮件地址：`user.mail`，或者在 `user.userprincipalname` 就是电子邮件地址时使用它
   - 将 **Name identifier format** 设为 `Email address`
   - 保留 Entra ID 的默认声明：新账号会从 `givenname` 和 `surname` 获得此人的姓名，账号会关联到此人的对象 ID，即 `objectidentifier`。可选：添加一个名为 `http://schemas.microsoft.com/identity/claims/displayname`、源属性为 `user.displayname` 的声明，改为用显示名称为新账号命名。OneUptime 会忽略其他声明

6. **分配用户和组**

   在应用程序的 **Users and groups** 中点击 **+ Add user/group**，选择要授予 SSO 访问权限的用户和组，然后点击 **Assign**。

7. **开启提供商并进行测试**

   在 OneUptime 中编辑提供商并开启 **已启用**，然后打开 **SSO 登录链接** 卡片中的链接并选择该提供商。您应当被带到 Microsoft 登录页面，然后返回 OneUptime。
:::
@tab Okta
Okta 是一款广泛使用、支持 SAML SSO 的身份平台。您需要一个具有管理员访问权限的 Okta 组织，以及 OneUptime 的管理员访问权限。在 OneUptime Cloud 上，如果 Okta Integration Network 中列出了 OneUptime，请从那里添加：它让用户既可以从 OneUptime 的 **使用 SSO 登录** 页面登录，也可以从其 Okta 仪表板登录，在首次登录时为其创建账号，并且只要求填写两个 ID，而不是 OneUptime 的 URL。

:::steps
1. **将 OneUptime 添加到 Okta**

   - 在 Okta Admin Console 中前往 **Applications** > **Applications**
   - 从 Okta Integration Network 添加：点击 **Browse App Catalog**，搜索 OneUptime，然后点击 **Add Integration**。Okta 会在 OneUptime 能显示 **OneUptime Project ID** 和 **OneUptime SSO Provider ID** 之前就要求填写它们：暂时在两者中都输入 `0`，您会在第 4 步替换它们。点击 **Done**，然后继续第 2 步
   - 否则，点击 **Create App Integration**，选择 **SAML 2.0** 并点击 **Next**，在 **App name** 中输入 "OneUptime"，然后点击 **Next**
   - Okta 会在显示自己的 URL 之前先要求填写 OneUptime 的 URL。暂时把您的 OneUptime 地址（例如 `https://oneuptime.com`）填入 **Single sign-on URL** 和 **Audience URI (SP Entity ID)**：您会在第 4 步替换这两个值
   - 将 **Name ID format** 设为 `EmailAddress`，将 **Application username** 设为 `Email`
   - 点击 **Next**，选择 **I'm an Okta customer adding an internal app**，然后点击 **Finish**

2. **复制 Okta 的 SAML 值**

   在应用程序的 **Sign On** 选项卡上，在 **SAML Signing Certificates** 中找到处于活动状态的证书：
   - 点击 **Actions** > **View IdP metadata**，复制 **登录 URL**（Identity Provider Single Sign-On URL）和 **签发者**（Identity Provider Issuer）
   - 点击 **Actions** > **Download certificate**，用文本编辑器打开 `.cert` 文件并复制其内容

3. **在 OneUptime 中创建提供商**

   前往 **项目设置** > **安全** > **SSO**，点击 **添加 SAML 提供商** 并填写：
   - **名称**：一个描述性的名称（例如 `Okta SAML`）
   - **登录 URL** 和 **签发者**：Okta 的值
   - **公开证书**：证书，包括 `BEGIN CERTIFICATE` 行和 `END CERTIFICATE` 行
   - **签名方法** 和 **摘要方法**：已在 **更多字段** 中设置好（`RSA-SHA256` 和 `SHA256`）

   保存，然后从打开的对话框中复制 **标识符（Entity ID）** 和 **回复 URL（断言使用者服务 URL）**。

4. **把 OneUptime 的 URL 交给 Okta**

   对于从 Okta Integration Network 添加的应用程序，在 **General** 选项卡上点击 **App Settings** 中的 **Edit**，然后设置：
   - **OneUptime Project ID** 和 **OneUptime SSO Provider ID**：OneUptime 的 **标识符（Entity ID）** `https://oneuptime.com/<project-id>/<provider-id>` 中的两个 ID

   点击 **Save**，并在 **Sign On** 选项卡上检查 **Application username format** 是否为 `Email`。

   对于您自己创建的应用程序，在 **General** 选项卡上点击 **SAML Settings** 中的 **Edit** 和 **Next**，然后设置：
   - **Single sign-on URL**：OneUptime 的 **回复 URL（断言使用者服务 URL）**
   - **Audience URI (SP Entity ID)**：OneUptime 的 **标识符（Entity ID）**

   可选：添加 attribute statement `firstName`（值为 `user.firstName`）和 `lastName`（值为 `user.lastName`），让新账号获得此人的姓名。点击 **Next**，然后点击 **Finish**。

5. **分配人员**

   在 **Assignments** 选项卡上点击 **Assign** > **Assign to People** 或 **Assign to Groups**，选择要授予 SSO 访问权限的人，为每个人点击 **Assign**，然后点击 **Done**。

6. **开启提供商并进行测试**

   在 OneUptime 中编辑提供商并开启 **已启用**，然后打开 **SSO 登录链接** 卡片中的链接并选择该提供商。您应当被带到 Okta 登录页面，然后返回 OneUptime。
:::
@tab 其他
OneUptime 的 SSO 使用 SAML 2.0，可与任何兼容的身份提供商配合使用：

:::steps
1. 获取身份提供商的 **登录 URL**（其 SSO 端点）、**签发者**（其实体 ID）和 **公开证书**（其 X.509 签名证书）。如果您的 IdP 只有在应用程序存在后才显示这些值，请先用您的 OneUptime 地址作为临时 URL 创建应用程序。
2. 在 OneUptime 中用这些值创建提供商，并从 **SSO 配置** 对话框（或 **查看 SSO 配置**）中复制 **标识符（Entity ID）** 和 **回复 URL（断言使用者服务 URL）**。
3. 在身份提供商的 SAML 应用程序中，将 **Assertion Consumer Service URL / Reply URL** 和 **Entity ID / Audience URI** 设为 OneUptime 的值，并将 **Name ID Format** 设为电子邮件地址。
4. **签名方法**（`RSA-SHA256`）和 **摘要方法**（`SHA256`）已在 **更多字段** 中设置好；它们只是给您看的备注，因为每个响应都会说明自己的签名方式
5. 为提供商开启 **已启用**，并使用 **SSO 登录链接** 卡片中的链接进行测试。
:::
:::

## OpenID Connect (OIDC)

项目也可以通过 OpenID Connect 提供商登录，例如 Google Workspace、Okta、Microsoft Entra ID、Auth0 或 Keycloak。您需要添加 OIDC 提供商的权限（**项目所有者**、**项目管理员** 或 **Create Project OIDC**），在 OneUptime Cloud 上还需要 **Scale** 套餐。

:::steps
1. 在身份提供商中注册一个可以使用带 PKCE 的授权码流程的应用（OIDC 客户端），并复制其 **签发者 URL**、**客户端 ID** 和 **客户端密钥**。
2. 在 OneUptime 中前往 **项目设置** > **安全** > **SSO**，在 SAML 提供商下方点击 **添加 OIDC 提供商**。
3. 输入 **名称**（用户在登录页面上看到的名称）、**签发者 URL**、**客户端 ID** 和 **客户端密钥**。也可以改为把提供商的发现 URL 粘贴到 **签发者 URL** 中。
4. 在 **登录** 步骤中，**团队** 默认是项目的成员团队：首次登录的人会加入这些团队。其余内容已在 **更多字段** 中填好：**发现 URL**（签发者后接 `/.well-known/openid-configuration`）、**范围**（`openid email profile`）、`email` 和 `name` 声明名称，以及描述（“Sign in with”加名称）。仅当您的提供商需要时才更改它们。只接受您自己可以邀请他人加入的团队：授予的访问权限超出您自身权限的团队会在 **团队** 下方注明。
5. 保存。**OIDC 配置** 对话框会打开并显示 **Redirect URI**：请把它添加到应用允许的重定向 URI 中。新的提供商默认处于关闭状态，因此随后请编辑它并开启 **已启用**。
6. 在为项目要求使用 SSO 之前，打开 **SSO 登录链接** 卡片中的链接并选择该提供商，通过它登录一次。
:::

## 身份提供商未验证的电子邮件地址

OpenID Connect 登录会根据身份提供商发送的电子邮件地址找到此人的 OneUptime 账号，也可能用这个地址创建账号。有些提供商允许用户在自己的账号上填写一个地址，而不必证明这个地址属于自己，并在标准的 `email_verified` 声明中说明这一点。因此，对于提供商表示未验证的地址，OneUptime 不会让任何人用它登录：否则，有人可以在自己的账号上填写别人的地址，以对方的身份登录。

| `email_verified` | 登录 |
| --- | --- |
| `true`，或 `"true"` 和 `1` | 继续 |
| 未发送，如 Microsoft Entra ID 和 AD FS | 继续 |
| `false`，或 `"false"` 和 `0` | 被拒绝 |
| 其他任何值，例如 `"yes"` | 被拒绝：OneUptime 无法判断 |

- 这条规则适用于每个账号，无论是在网页上还是在移动应用中：已有的账号（包括管理员的账号），以及登录本会创建的账号。被拒绝的登录不会创建账号，不会把任何人加入团队，不会接受邀请，也不会发送电子邮件。
- OneUptime 从地址的来源处读取 `email_verified`，即 ID 令牌或 userinfo 端点，并且只在地址是 `email` 声明时才读取。设置为在其他声明中发送地址的提供商，例如 `preferred_username` 或 `upn`，会像以前一样让人登录，因此请使用用户无法自行更改的声明。
- 此人会看到 "Your identity provider did not confirm your email address."，并被要求在您的身份提供商处验证地址，或请您在那里将其标记为已验证，然后重新登录。移动应用会显示 `provider_email_not_verified` 以及同样的建议。当某个账号使用该地址时，其所属项目的审计日志会把这次尝试记录为一次登录失败。
- SAML 提供商不读取 `email_verified`，状态页面、仪表板和表单的 OpenID Connect 提供商也不读取，它们让人以各自的私人用户身份登录。

会验证所发送地址的提供商，例如 Google 和 Okta，会像以前一样让人登录。authentik 和 Keycloak 可能需要修改：

:::tabs
@tab authentik
authentik 2025.10 及更高版本使用默认的 `email` 范围映射时，会为所有人把 `email_verified` 发送为 `false`，因此在您替换该映射之前，没有人能通过它登录，具体做法见 authentik 的指南 [Verify email addresses](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/)：

1. 在 **Customization** > **Property Mappings** 中点击 **New Property Mapping**，选择 **Scope Mapping**，然后点击 **Next**。
2. 为映射命名，将 **Scope name** 设为 `email`，输入指南中与您的用户地址验证方式相符的 **Expression**，然后点击 **Finish**。
3. 打开应用程序的提供商，在 **Scopes** 中用您的映射替换默认的 `email` 映射，然后保存提供商。

只要用户能在 authentik 中自行更改地址，就不要为每个地址都发送 `true`：这样的映射会为任何人填在自己账号上的任何地址作保。2025.10 之前的版本会为每个地址发送 `true`，因此不要让用户在其中自行更改地址。
@tab Keycloak
对于地址未经验证的人，Keycloak 会把 `email_verified` 发送为 `false`：管理员在 **Email verified** 关闭时创建的人，以及在 **Verify email** 关闭期间注册或更改了地址的人。

- 要让他们验证地址，请在 **Realm settings** > **Login** > **Email settings** 中开启 **Verify email**。之后 Keycloak 会在每个人下次登录时要求其通过电子邮件验证地址，因此该 realm 需要配置好邮件服务器。
- 要亲自为某个人的地址作保，请在 Keycloak 中此人的页面上开启 **Email verified**，然后点击 **Save**。
- 对于来自 LDAP 或 Active Directory 的人，请在 **User federation** 中该提供商的 **Advanced settings** 里开启 **Trust Email**。之后 Keycloak 会在导入某人时把其地址标记为已验证：对于之前已导入的人，请开启 **Email verified**。
:::

## 同时退出身份提供商的登录

退出 OneUptime 后，用户在身份提供商处仍保持登录。因此在共享计算机上，例如 NOC 屏幕或自助终端，下一个在登录页面选择该提供商的人会以离开的那个人的身份进入。在 SAML 或 OIDC 提供商的 **更多字段** 下开启 **同时退出身份提供商的登录**，即可在有人退出 OneUptime 时也结束其在提供商处的会话。该设置默认关闭：在个人笔记本电脑上，它也会让用户退出所有使用该提供商的其他应用。它适用于开启后在浏览器中登录的人；移动应用只退出 OneUptime。

:::tabs
@tab SAML
在 **更多字段** 下，把身份提供商的退出登录 URL 填为提供商的 **退出登录 URL**：没有它就无法开启该开关。然后把 **SSO 配置** 对话框中的 **单点注销 URL**，以及 OneUptime 用来签名其退出请求的证书提供给身份提供商；证书可在同一对话框的 **下载签名证书** 中获取。

| 身份提供商 | 退出登录 URL | 单点注销 URL 和证书填在哪里 |
| --- | --- | --- |
| Okta | **Sign On** 标签页 **View SAML setup instructions** 中的 **Identity Provider Single Logout URL** | 在 **General** 标签页编辑 **SAML Settings**，点击 **Show Advanced Settings** 并选中 **Allow application to initiate Single Logout**。将 **Single Logout URL** 设为单点注销 URL，将 **SP Issuer** 设为标识符（Entity ID），并把证书上传为 **Signature Certificate**。 |
| Microsoft Entra ID | **Set up OneUptime** 中的 **Logout URL** | 在 **Basic SAML Configuration** 中，将 **Logout Url (Optional)** 设为单点注销 URL。Entra ID 不需要证书。 |
| Keycloak | 领域的 SAML 端点，与登录 URL 相同 | 在客户端的 **Advanced** 标签页，将 **Logout Service Redirect Binding URL** 设为单点注销 URL。保持 **Front channel logout** 开启。只要 **Client signature required** 如上文设置保持关闭，Keycloak 就不需要证书。 |

在那里退出后，身份提供商会把浏览器送回单点注销 URL，由它打开登录页面，或提示身份提供商未确认这次退出。当用户在身份提供商处，或在使用它的其他应用中退出时，会向其应用发送退出请求的身份提供商（如 Keycloak 和 Microsoft Entra ID）也会让其退出 OneUptime。OneUptime 只接受身份提供商签名的请求。
@tab OpenID Connect
OneUptime 让浏览器退出登录后，浏览器会转到提供商自己的退出页面，提供商再把它送回 OneUptime 登录页面。请在提供商处注册该页面：**OIDC 配置** 对话框会将其显示为退出登录后的重定向 URI，提供商称之为 post-logout redirect URI。像 Google 这样发现文档中没有 `end_session_endpoint` 的提供商无法开启此设置。

| 身份提供商 | 在哪里注册退出登录后的重定向 URI |
| --- | --- |
| Okta | 在应用集成的 **General** 标签页，点击 **General Settings** 中的 **Edit**，将其添加到 **Sign-out redirect URIs**。 |
| Microsoft Entra ID | 在应用注册的 **Authentication** 中，将其添加到 **Web** 平台的 **Redirect URIs**。**Front-channel logout URL** 是另一项设置，OneUptime 不使用。 |
| Auth0 | 在应用的 **Settings** 中，将其添加到 **Allowed Logout URLs**。2023 年 11 月 14 日之前创建的租户还需要在租户的 **Advanced** 设置中开启 **RP-Initiated Logout End Session Endpoint Discovery**，这样其发现文档才会列出 `end_session_endpoint`。 |
| Keycloak | 在客户端设置中，将其添加到 **Valid post logout redirect URIs**（Keycloak 19 及更高版本）。 |

未注册该地址的提供商会在有人退出 OneUptime 后显示自己的错误页面，而不是把人送回；但用户仍已退出 OneUptime。
:::

## 重新登录以确认是您本人

在有人更改登录方式或删除账户之前，OneUptime 会要求其[确认是本人](/docs/introduction/your-account#确认是你本人)。只通过您的身份提供商登录、在 OneUptime 中没有密码或通行密钥的人，用 **重新登录** 确认：OneUptime 把此人送到提供商，并要求提供商让此人重新登录。只有当提供商告知此人在那一刻或之后登录时才算数，两边时钟允许前后一分钟的误差。若提供商用已有的会话直接让此人重新登录，或不告知此人何时登录，就什么也确认不了，此人会被告知请您更改设置。

:::tabs
@tab SAML
OneUptime 发送 `ForceAuthn="true"`，并从断言的 `AuthnInstant` 读取此人的登录时间。

| 身份提供商 | 要设置什么 |
| --- | --- |
| Okta | 在 **General** 标签页编辑 **SAML Settings**，点击 **Show Advanced Settings**，将 **Honor Force Authentication** 设为 **Yes**。设为 **No** 时，Okta 会忽略该请求。OneUptime 会在 Okta 提供商旁边提醒您这一点。 |
| Microsoft Entra ID | 无：Entra ID 会遵从该请求，它的 `AuthnInstant` 就是此人的登录时间。 |
| Keycloak | 无：Keycloak 会遵从该请求，但 26.8.2 及更早版本在 Keycloak 登录页面上重新开始登录时可能跳过它，26.8.3 和 27.0.0 修复了这一点。它的 `AuthnInstant` 是它应答的时间，而不是此人登录的时间，因此 OneUptime 无法核实 Keycloak 是否再次询问了此人，并会在该提供商旁边说明。如需由 OneUptime 自己核实，请通过 OpenID Connect 连接 Keycloak。 |
| Google Workspace | 无需设置。Google 没有说明是否遵从该请求。它的 `AuthnInstant` 是此人上次登录 Google 的时间，因此仍登录着 Google 的人要先退出 Google。 |
@tab OpenID Connect
OneUptime 发送 `prompt=login` 和 `max_age=0`（对 Microsoft Entra ID 只发送 `prompt=login`），并从 ID 令牌的 `auth_time` 读取此人的登录时间。

| 身份提供商 | 要设置什么 |
| --- | --- |
| Okta | 无：Okta 两者都遵从，并始终发送 `auth_time`。 |
| Microsoft Entra ID | 在应用注册的 **Token configuration** 中点击 **Add optional claim**，选择 **ID** 并添加 `auth_time`：Entra ID 只把它作为可选声明发送。它遵从 `prompt=login`。OneUptime 不向它发送 `max_age`：Microsoft 没有记录这个参数，并且有报告称它会让 Entra ID 返回一个已经过期的 ID 令牌。 |
| Keycloak | 在客户端上保留 `basic` 客户端作用域：它带有 `auth_time`。Keycloak 25 及更高版本会给每个客户端加上这个作用域。 |
| Google Workspace | 在 **Google Auth Platform** > **Settings** > **Advanced Settings** 中为 OAuth 客户端开启 **Session age claims**；应用必须已发布并已验证。Google 不接受这两个请求，因此 OneUptime 改为向它请求 `auth_time`，仍登录着 Google 的人要先退出 Google。 |
:::

## SSO 用户的角色和团队

OneUptime 不会映射身份提供商中的角色或组。一个人能做什么取决于其所在的团队：提供商会把新来的人加入它的 **团队**，而团队及其权限在 OneUptime 中管理，如 [用户、团队与权限](/docs/permissions/index) 所述。要让团队成员与身份提供商保持同步，请使用 [SCIM](/docs/identity/scim)。某人登录时加入的每个团队，都会作为登录者本人的更改记录在该团队的 **审计日志** 页面上。

提供商的团队决定了通过它登录的人能做什么，因此只有当保存者本人可以邀请他人加入这些团队时，提供商才能保存。每次保存都会重新检查：如果提供商的团队授予的访问权限超出您自身的权限，则只有访问权限能够涵盖这些团队的人（例如项目所有者）才能更改它。在此检查推出之前保存的提供商会继续把人登录到其团队中。任何可以编辑提供商的人仍然可以关闭它，以便立即停止它。

## 域名

**使用 SSO 登录** 会询问电子邮件地址，并提供服务于该地址所属域名的提供商。它不读取任何账户：在您的项目中有账户的地址和完全没有账户的地址得到的回答相同，因此该页面不会透露谁拥有账户。要在那里被提供，提供商需要列出它服务的域名：

1. 在 **项目设置** > **高级** > **域名** 中添加您的域名，在其所在行点击 **验证域名**，并将显示的 TXT 记录添加到该域名的 DNS。一旦找到该记录，域名即通过验证。
2. 编辑提供商，在 **登录** 步骤的 **域名** 中选择该域名。只会列出项目中已验证的域名。

此后，**使用 SSO 登录** 会把该提供商提供给该域名下的每个地址，无论是谁输入的。域名必须完全一致：`acme.com` 不包括 `eu.acme.com`，因此请添加人们用来登录的每个域名。

在域名功能出现之前设置的提供商，在 OneUptime 升级时获得了其项目的已验证域名：项目验证过的每个域名，除非另一个项目也验证了它。如果这样的域名是您的，请自行选择。添加了但从未验证的域名不会给任何提供商。

没有已验证域名的提供商在那里不会提供给任何人。它的 **域名** 列显示 **无已验证域名**，提供商上方的通知会指出它并说明该怎么做。在项目还没有已验证域名时，通知中的 **验证域名** 会打开 **域名**。

邮箱属于其他域名的人（例如外部协作者）在那里也找不到提供商。请把项目的 SSO 登录链接分享给他们：从提供商下方的 **SSO 登录链接** 卡片复制。它列出项目的提供商，不询问邮箱地址，因此不会透露谁有账户。从您的身份提供商发起的登录同样有效，无论域名是什么。

## 为项目要求使用 SSO

设置提供商并不会阻止任何人使用密码登录。要让 SSO 成为进入项目的唯一方式，请使用 **项目设置** > **安全** > **SSO** 中提供商下方的 **登录时要求使用 SSO** 开关：

:::steps
1. 先使用 **SSO 登录链接** 卡片中的链接测试您的提供商。
2. 开启 **登录时要求使用 SSO**。OneUptime 会在保存任何内容之前询问：从那时起，项目中的每个人（包括您自己）都必须使用 SSO 登录才能打开项目，任何使用密码登录的人都会被锁定在项目之外，直到使用 SSO 登录。
3. 点击 **要求使用 SSO** 进行确认。开关会立即保存，没有单独的保存按钮。
:::

开启 **登录时要求使用 SSO** 需要一个能把人登录到该项目的提供商：项目自己的一个已开启的 SAML 或 OIDC 提供商，或者一个已开启且能把人登录到该项目的全局提供商。没有这样的提供商时，OneUptime 会拒绝，并提示先为项目开启一个提供商并进行测试。如果您选择项目要求的提供商，它必须是其中之一；以后要求另一个提供商时，也会进行同样的检查。

在 **登录时要求使用 SSO** 已开启时仍以开启状态发送它的保存，或者指定项目已经要求的提供商的保存，也会以同样的方式检查——API、Terraform 等工具在每次保存时常常会发送所有设置。因此，当项目没有能让人登录的提供商，或者它要求的提供商后来被关闭时，这样的保存无论还更改了什么，都会以相同的措辞被拒绝：请先开启一个提供商、要求另一个提供商，或者关闭 **登录时要求使用 SSO**。

新项目也遵循同样的规则。新项目还没有自己的提供商，因此在 **登录时要求使用 SSO** 已开启的情况下创建项目（只有主管理员可以这样做）需要一个已开启且能把人登录到每个项目的全局提供商；没有这样的提供商时，会以相同的措辞被拒绝。请先创建项目，设置并测试其提供商，然后再开启该开关。

当整个服务器要求使用 SSO 时（**Admin** > **设置** > **单点登录** > **登录时要求使用 SSO**），创建任何项目也都需要这样的全局提供商，否则包括创建者在内，没有人能打开该项目。没有这样的提供商时，创建项目会被拒绝，消息会请服务器管理员开启一个。主管理员仍然可以创建项目。

关闭 **登录时要求使用 SSO** 会在您切换开关时立即保存，成员可以马上重新使用密码进入——除非恰好在同一时刻有人再次开启它，此时应用服务器最多可能需要一分钟才能跟上。项目所有者、项目管理员以及拥有 **Edit Project** 权限的成员可以更改它；其他人看到的开关处于锁定状态，并会显示他们所需的权限。

> [!NOTE]
> 在 OneUptime Cloud 上，要求使用 SSO 需要 **Scale** 套餐，而关闭它在任何套餐上都可以。低于 Scale 时，**项目设置** > **安全** > **SSO** 会显示套餐的升级提示；对于 Scale 试用期结束后仍要求使用 SSO 的项目，升级提示下方也会显示 **登录时要求使用 SSO**，以便将其关闭。再次开启需要 **Scale**。

### 通过 SSO 管理成员的登录

要求使用 SSO 能把项目的数据挡在你的身份提供商之后，但你的成员仍可以在 OneUptime 中设置密码、通行密钥和双因素身份验证，而这些是你的项目从不要求的。在 **登录时要求使用 SSO** 开启期间，它下方的第二个开关 **通过 SSO 管理登录** 可以阻止这一点。不过在 OneUptime Cloud 上，仍会为每个让他们登录的提供商要求一次双因素身份验证。

如果某人所属的每个项目（包括其受邀加入的任何项目）都要求使用 SSO 并开启了 **通过 SSO 管理登录**，那么此人的登录就由 SSO 管理。此后他们无法设置密码、通行密钥、安全密钥、身份验证器应用、备用代码或双因素身份验证，**忘记密码？** 不会给他们发送链接，他们的 **用户配置** 会显示其身份提供商，而不再提供这些设置。登录本身没有任何变化：他们已有的密码仍然可以让他们登录 OneUptime，你的项目也照常要求使用 SSO。

该规则每次都会检查，因此：

- **所在项目不管理登录的人**：一旦此人成为某个不要求 SSO、或未开启 **通过 SSO 管理登录** 的项目的成员，或受邀加入这样的项目，就会拿回自己的设置，其 **用户配置** 会将该项目列为原因。离开该项目后，其登录会再次受到管理。一个账户可以属于多个组织，因此一个组织绝不会替另一个组织的项目做决定。
- **使用不同提供商的项目**：如果某人所在的两个项目都管理登录，且各自使用自己的身份提供商，此人仍受管理，其配置会列出这两个提供商。
- **主管理员** 始终保留自己的设置，但有一个例外：在无法发送邮件的自托管部署上，注册之后才成为主管理员的人，首次使用全局 SSO 登录时会失去这些设置，此时应设置新密码。
- **成员之前设置的内容** 会被保留，但在被清除之前你的项目不会使用：你的项目所有者可以将其清除（见下文），服务器管理员也可以在 Admin Dashboard 中此人的 **认证** 页面上，通过 **清除登录设置** 将其清除。在无法发送邮件的自托管部署上，此人首次使用全局 SSO、Google 或 Microsoft 登录时也会将其删除。不过在 OneUptime Cloud 上，仍会为每个让他们登录的提供商要求一次第二步：不再有代码的人，可以请项目所有者清除其登录设置，或写信给 support@oneuptime.com。

**通过 SSO 管理登录** 会在你切换开关时立即保存，不会删除任何内容，关闭它会立即把设置还给所有人。能更改 **登录时要求使用 SSO** 的人也能更改它，所需的套餐也相同。当 **登录时要求使用 SSO** 关闭时，它会被隐藏，也不会改变任何内容。

### 清除成员之前保存的内容

在 **通过 SSO 管理登录** 开启期间，你的项目所有者会在它下方看到项目中仍有多少成员在 OneUptime 中保存着密码或双因素身份验证。**清除登录设置** 会在询问确认后删除他们的密码及任何重置链接或登录链接、通行密钥、安全密钥、身份验证器应用和备用代码，关闭双因素身份验证，并结束他们未使用 SSO 登录的会话。此操作无法撤销。

一个账户可以属于多个组织，因此你只能清除你的组织所负责的人员的设置。你的组织就是你拥有的项目：只有当某人所属的每个项目（包括其受邀加入的任何项目）都是你担任 **项目所有者** 且开启了 **通过 SSO 管理登录** 的项目时，此人的设置才会被清除。其他人都会保留自己的设置：

- 属于或受邀加入你不拥有的项目、或不通过 SSO 管理登录的项目的人；
- 仅受邀加入你的项目但尚未加入的人；
- 主管理员和你自己：请在你的 **用户配置** 中更改自己的设置。

要只清除一个人，请打开 **用户**：您可以清除的每个人的行上都显示 **已保存登录设置**，其菜单中的 **清除登录设置** 会按照同样的规则，在列出将删除内容的确认之后，只清除这个人的设置。

每个被清除设置的人都会收到一封电子邮件，说明删除了哪些内容以及现在要使用 SSO 登录，你的项目的审计日志会将此次清除记录为你的操作。只有登录仪表板的 **项目所有者** 才能清除：绝不能使用 API 密钥。清除时，会先要求你[确认是本人](/docs/introduction/your-account#确认是你本人)。

## 关闭或删除提供商

| 您更改的内容 | 通过该提供商登录的人 |
| --- | --- |
| 关闭或删除它 | 在要求使用 SSO 的地方，下次请求时重新使用 SSO 登录 |
| 新的证书或客户端密钥、其他 URL、新名称或其他团队 | 保持登录状态 |
| 开启它 | 可以立即通过它登录 |

关闭或删除 SAML 或 OIDC 提供商，会结束通过它进行的登录。在要求使用 SSO 的项目中（无论是项目自身要求，还是因为整个服务器要求）：

- 所有通过它登录的人都必须在下次请求时重新使用 SSO 登录，他们打开的页面会立即停止接收实时更新。
- 有人在通过它登录后连接的 MCP 客户端会在该项目中停止工作。请在使用 SSO 登录后重新连接它。
- 重新开启提供商不会恢复这些登录：用户需要再次通过它登录。

更改提供商的其他任何内容都会让所有人保持登录状态：新的证书或客户端密钥、其他 URL、新名称或其他团队。登录在发生时已经过检查，下一次登录会使用新的设置。

当项目要求使用 SSO 时，OneUptime 会保留一条进入的途径：您不能关闭或删除人们可以用来登录该项目的最后一个提供商（包括能把人登录到该项目的全局提供商），也不能关闭或删除项目要求的提供商。请先关闭 **登录时要求使用 SSO**。

开启提供商后，人们可以立即通过它登录。

当整个服务器要求使用 SSO 时（**Admin** > **设置** > **单点登录** > **登录时要求使用 SSO**），每个项目都会以同样的方式保留一条进入的途径，即使项目本身不要求使用 SSO：请先为它开启另一个提供商。

全局提供商也遵循同样的规则：如果对某个全局提供商或其附加项目的更改会让要求使用 SSO 的项目没有提供商，该更改会被拒绝，并指明该项目。请参阅 [全局 SSO](/docs/identity/global-sso#关闭或删除提供商)。

在项目和服务器都不要求使用 SSO 的地方，关闭提供商会阻止通过它进行新的登录。已经登录的人会保持登录状态，就像使用密码登录的人一样。

## 低于 Scale 套餐时保留的提供商

项目仍有的 SAML 或 OIDC 提供商，在 Scale 试用期结束或套餐降级后会继续让人登录。因此，低于 Scale 时，**SSO** 页面会在升级提示下方列出项目的提供商（**仍在配置的 SAML 提供方**、**仍在配置的 OIDC 提供方**）：

- **关闭** 会立即停止提供商。OneUptime 会先询问。
- **删除** 会将其删除。

添加提供商、更改提供商或重新开启提供商都需要 **Scale**。谁可以执行每项操作与 Scale 套餐下相同：关闭提供商需要编辑它的权限，删除它需要删除它的权限。

当项目仍要求使用 SSO 时，其 **SSO** 页面还会显示 **登录时要求使用 SSO**：请在关闭最后一个提供商之前先关闭它。在此之前，人们可以用来登录的最后一个提供商无法被关闭或删除，因此不会有人被锁定在项目之外。

状态页面的 **单点登录** 页面会以同样的方式，在其 **SAML** 和 **OIDC** 标签页上列出状态页面自己的提供商。当状态页面仍要求使用 SSO 时，这两个标签页也会显示 **登录时要求使用 SSO**：请在关闭其提供商之前先关闭它，否则其私有用户将完全无法登录。

## 故障排查

:::details "SSO Config not found"
提供商已关闭，或者链接指向的提供商已不存在。新的提供商默认处于关闭状态：请编辑它并开启 **已启用**。
:::

:::details "No teams added."
此人尚未加入项目，而提供商没有可以把此人加入的 **团队**。请编辑提供商并至少选择一个团队，例如项目的成员团队。
:::

:::details "Issuer URL does not match"
IdP 断言中的签发者不是提供商的 **签发者**。请从 IdP 重新复制它（Keycloak 的 realm URL、**Microsoft Entra Identifier** 或 Okta 的 Identity Provider Issuer），使两者完全一致。
:::

:::details "SAML Audience does not match"
响应的 audience 不是此提供商的 **标识符（Entity ID）**：您的 IdP 是为其他应用程序创建的这个响应。请在 IdP 中把应用程序的 entity ID 设为 **查看 SSO 配置** 中的 **标识符（Entity ID）**：在 Keycloak 中为 **Client ID**，在 Entra ID 中为 **Identifier (Entity ID)**，在 Okta 中为 **Audience URI (SP Entity ID)**。仅以 OneUptime 的地址（例如 `https://oneuptime.com`）作为 entity ID 设置的 IdP 仍可继续使用。
:::

:::details "SAML Recipient does not match"
响应的 recipient 不是此提供商的 **回复 URL**：响应是发往另一个地址的。请在 IdP 中把应用程序的 reply URL 设为 **查看 SSO 配置** 中的 **回复 URL（断言使用者服务 URL）**：在 Keycloak 中为 **Assertion Consumer Service POST Binding URL**，在 Entra ID 中为 **Reply URL (Assertion Consumer Service URL)**，在 Okta 中为 **Single sign-on URL**。"SAML Destination does not match" 的原因和解决方法相同。
:::

:::details "SAML response has expired"
响应到达 OneUptime 的时间晚于您的 IdP 允许的时间，或晚于签发后 10 分钟：请重新登录。如果反复出现，说明您的 IdP 或 OneUptime 服务器的时钟不准；OneUptime 允许两者相差最多 3 分钟。"SAML response is not valid yet" 是同一问题的反方向。
:::

:::details "SAML response was already used"
您的 IdP 的每个响应只能登录一次。登录后在浏览器中后退，或重新加载 IdP 让您经过的页面，都会再次发送同一个响应：请从 OneUptime 或从您的 IdP 重新登录。
:::

:::details "This account is linked to someone else."
Microsoft Entra ID 用某个账号的电子邮件地址让某人登录，而该账号已通过此提供商关联到另一个对象 ID：现在 Entra ID 中是另一个人持有这个地址，或者此人的 Entra ID 账号被重新创建过。OneUptime 会拒绝这次登录，这样之后持有该地址的人就无法使用这个账号。如果账号确实属于此人，请将其从项目中移除后再重新添加：其下一次登录会把账号关联到新的对象 ID。
:::

:::details "Your identity provider did not confirm your email address."
您的 OpenID Connect 提供商把 `email_verified` 发送为 `false`，或者既不是 true 也不是 false 的值，因此 OneUptime 没有让任何人登录。请在您的身份提供商处验证该地址，或在那里将其标记为已验证，然后重新登录。[身份提供商未验证的电子邮件地址](#身份提供商未验证的电子邮件地址) 说明了在 authentik 和 Keycloak 中要修改什么。
:::

:::details 登录因签名或证书错误而失败
把 IdP 当前的签名证书粘贴到 **公开证书** 中，包括 `BEGIN CERTIFICATE` 行和 `END CERTIFICATE` 行。对于 Entra ID，请下载 **Base64** 证书，而不是原始证书；对于 Okta，请下载处于活动状态的签名证书；对于 Keycloak，请下载正确 realm 的证书。
:::

:::details "Encrypted SAML Responses are not supported"
OneUptime 不会解密断言。请在 IdP 中关闭该应用程序的断言加密，使其发送未加密的已签名断言。
:::

:::details "SAML response did not include a valid email address"
OneUptime 从 Name ID 读取电子邮件地址。请将 Name ID 设为用户的电子邮件：在 Keycloak 中为 **Name ID Format** `email` 加 **Force Name ID Format**，在 Entra ID 中为 **Unique User Identifier (Name ID)**，在 Okta 中为 **Name ID format** `EmailAddress` 和 **Application username** `Email`。该地址必须与此人的 OneUptime 账号一致。
:::

:::details Entra ID: AADSTS700016
Entra ID 中的 **Identifier (Entity ID)** 与 OneUptime 的不一致。请从 **查看 SSO 配置** 重新复制；两个值必须完全相同。
:::

:::details Okta: 404，或 audience 不匹配
Okta 中的 **Single sign-on URL** 必须与 OneUptime 的 **回复 URL** 完全一致，**Audience URI** 必须与 OneUptime 的 **标识符（Entity ID）** 完全一致。请确认两者都已替换掉临时值。
:::

:::details 用户未分配给应用程序
Entra ID 和 Okta 只会让分配给应用程序的人登录。请分配该用户，或分配其所在的组。
:::

:::details Keycloak: 重定向循环
请检查正确 realm 中的客户端上，**Valid Redirect URIs** 和 **Assertion Consumer Service POST Binding URL** 是否已按上文设置。
:::

## 后续步骤

:::cards
- [全局 SSO](/docs/identity/global-sso): 在自托管实例上为所有项目使用一个身份提供商。
- [SCIM](/docs/identity/scim): 让身份提供商自动添加和移除人员。
- [用户、团队与权限](/docs/permissions/index): 新来的人加入的团队允许他们做什么。
:::
