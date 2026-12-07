# 이메일 공급자

OneUptime의 메일을 SMTP 서버 대신 이메일 공급자의 HTTPS API로 보냅니다. 지원하는 공급자는 Amazon SES, SendGrid, Mailgun, Postmark, Resend입니다. 프로젝트는 SMTP 구성에서 공급자를 고르고, 자체 호스팅 설치는 OneUptime 자체의 메일을 모두 공급자를 통해 보낼 수 있습니다. API에는 포트 443의 HTTPS로 연결하므로 SMTP 포트를 막는 네트워크에서도 메일이 나가며, 각 공급자의 키는 암호화되어 저장됩니다.

:::cards
- [Amazon SES](#amazon-ses): IAM 액세스 키, AWS 계정의 IAM 역할 또는 서버 자체의 IAM 역할과, 보낸 사람을 확인한 리전.
- [SendGrid](#sendgrid): Mail Send 액세스 권한이 있는 API 키.
- [Mailgun](#mailgun): API 키, 보내는 도메인과 그 리전.
- [Postmark](#postmark): 서버의 API 토큰.
- [Resend](#resend): 보내기 권한이 있는 API 키.
- [환경 변수](#환경-변수로-서버의-이메일-설정하기): Helm values나 `config.env`로 자체 호스팅 서버의 이메일을 설정합니다.
- [문제 해결](#문제-해결): 각 공급자의 거부가 뜻하는 것.
:::

## 공급자 선택하기

:::tabs
@tab 프로젝트
**프로젝트 설정 > 알림 > 알림 채널** 에서 **추가 설정** 을 열고, **사용자 지정 SMTP 구성** 카드에서 **SMTP 구성 만들기** 를 클릭합니다. **공급자** 단계에서 **이름** 을 입력하고 공급자를 고릅니다. 다음 단계에서는 그 공급자의 설정을, **보낸 사람** 단계에서는 **보낸 사람 이메일** 과 **보낸 사람 이름** 을 묻습니다. 저장한 뒤에는 구성 행의 **테스트 이메일 보내기** 로 작동 여부를 확인할 수 있습니다.
@tab 자체 호스팅 인스턴스
Admin Dashboard에서 **설정** 을 열고 **알림 > 이메일** 을 엽니다. **이메일 서버 설정** 카드에서 **서버 편집** 을 클릭하고 **이메일 서버 유형** 으로 공급자를 고릅니다. 그 아래에 **Amazon SES 설정** 같은 공급자의 카드가 나타납니다. **Amazon SES 편집** 같은 편집 버튼을 클릭하고 공급자의 설정과 **보낸 사람** 단계를 채웁니다. 필요한 것이 모두 채워질 때까지 카드에는 빠진 것이 표시되고, 메일은 모두 채워야 할 설정을 알려 주는 메시지와 함께 거부됩니다. 코드로 배포하는 서버는 대신 환경 변수로 이를 설정할 수 있습니다. [환경 변수로 서버의 이메일 설정하기](#환경-변수로-서버의-이메일-설정하기)를 참고하세요.
:::

| 공급자 | 필요한 정보 | OneUptime이 보내는 곳 |
| --- | --- | --- |
| Amazon SES | 액세스 키 ID, 비밀 액세스 키, 지역 | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API 키 | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API 키, 도메인, 지역 | `https://api.mailgun.net` 또는 `https://api.eu.mailgun.net` |
| Postmark | 서버 API 토큰 | `https://api.postmarkapp.com/email` |
| Resend | API 키 | `https://api.resend.com/emails` |

모든 메일은 텍스트 파트와 함께, 이미지 (OneUptime 로고, 스크린샷) 를 인라인 첨부 파일로 담아 보냅니다. 공급자가 보내는 속도를 제한하거나 공급자 쪽에서 실패하면, OneUptime은 공급자가 요청한 시간만큼 기다린 뒤 다시 시도합니다. 그 밖의 거부는 공급자의 응답과 함께 알림 로그에 남습니다.

## Amazon SES

:::steps
### 보낸 사람 확인하기

[Amazon SES 콘솔](https://console.aws.amazon.com/ses/) 에서 메일을 보낼 리전을 고르고, **Identities** 에서 보내는 주소나 그 도메인을 확인합니다. 계정이 SES 샌드박스에 있는 동안에는 받는 사람도 하나하나 확인하거나 프로덕션 액세스를 요청하세요.

### 액세스 키 만들기

OneUptime용 IAM 사용자를 만들어 확인한 자격 증명에 대해 `ses:SendEmail` 을 허용하는 정책을 붙인 다음, 이 사용자의 액세스 키를 만듭니다.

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

AWS의 자체 호스팅 설치는 키 없이 같은 정책으로 [서버의 IAM 역할로 로그인](#서버의-iam-역할로-로그인) 할 수도 있습니다. 프로젝트의 구성도 키 없이 [AWS 계정의 IAM 역할로 로그인](#aws-계정의-iam-역할로-로그인) 할 수 있습니다.

### Amazon SES 단계 채우기

**인증 유형** 은 **액세스 키** 로 두고, **액세스 키 ID** 와 **비밀 액세스 키**, 그리고 자격 증명을 확인한 **지역** (예: `us-east-1`) 을 입력합니다.
:::

### 서버의 IAM 역할로 로그인

자체 호스팅 설치는 IAM 역할로 자체 메일을 보낼 수 있으며, OneUptime에는 액세스 키가 저장되지 않습니다. AWS에서는 AWS가 서버에 부여하는 역할이고, 그 밖의 곳에서는 IAM Roles Anywhere로 로그인하는 역할입니다. 자격 증명은 몇 시간 안에 만료되며, OneUptime은 만료되기 전에 새 자격 증명을 가져옵니다. 이는 서버 자체의 메일에만 해당합니다. 서버의 역할은 프로젝트가 아니라 서버 자체의 AWS ID이기 때문입니다. 프로젝트의 Amazon SES 구성은 액세스 키 또는 [AWS 계정의 IAM 역할](#aws-계정의-iam-역할로-로그인) 로 로그인합니다.

역할에 위의 정책을 부여한 다음, OneUptime을 그 역할로 실행합니다.

:::tabs
@tab Amazon EKS
서비스 계정용 IAM 역할을 사용하는 경우, 클러스터의 OIDC 공급자를 신뢰하는 정책으로 역할을 만들고, Helm 차트가 역할의 ARN을 가진 서비스 계정을 만들도록 합니다. OneUptime의 app 및 worker 파드가 이 계정으로 실행됩니다.

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

EKS Pod Identity를 사용하는 경우, 대신 역할과 그 서비스 계정 사이에 Pod Identity 연결을 만들고 주석은 생략합니다.
@tab Amazon ECS
역할을 OneUptime 작업 정의의 **Task role** 로 설정합니다.
@tab Amazon EC2
역할을 인스턴스 프로파일로 인스턴스에 연결합니다. 인스턴스의 Docker에서 OneUptime을 실행한다면, 컨테이너가 접근할 수 있도록 인스턴스 메타데이터의 홉 제한을 2로 올립니다.

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
AWS 밖, 즉 자체 서버나 다른 클라우드에서는 서버가 IAM Roles Anywhere를 통해 역할로 로그인합니다. IAM Roles Anywhere는 X.509 인증서를 역할의 자격 증명으로 교환해 줍니다. IAM Roles Anywhere에서 인증 기관의 트러스트 앵커와 역할의 프로필을 만듭니다. 그런 다음 AWS의 자격 증명 도우미 `aws_signing_helper`를 인증서, 그 개인 키, 그리고 프로필이 도우미를 `credential_process`로 실행하는 AWS 구성 파일과 함께 한 폴더에 둡니다.

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Docker Compose에서는 `docker-compose.yml` 옆의 `docker-compose.override.yml`에서 폴더를 읽기 전용으로 마운트하고 파일과 프로필을 지정합니다.

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Helm 차트에서는 `extraVolumes`와 `extraVolumeMounts`로 구성, 인증서, 그 키를 Secret에서 마운트하고, `extraEnv`로 `AWS_CONFIG_FILE`과 `AWS_PROFILE`을 설정하며, 도우미는 OneUptime 이미지를 기반으로 만든 이미지에 넣습니다. Secret에는 최대 1 MB만 들어갑니다. OneUptime은 도우미를 셸 없이, 전체 경로로, 최대 30초 동안, 그리고 자신이 바꿀 수 없는 구성 파일에서만 실행합니다. 쓸 수 있는 구성 파일은 거부됩니다.
:::

그런 다음 Admin Dashboard에서 **Amazon SES 편집** 을 클릭하고, **인증 유형** 으로 **이 서버의 IAM 역할** 을 선택한 뒤 **지역** 을 입력합니다. 저장하면 이전에 저장된 액세스 키는 삭제됩니다.

OneUptime은 AWS SDK와 같은 곳에서 다음 순서로 서버의 자격 증명을 찾습니다: 환경의 `AWS_ACCESS_KEY_ID` 와 `AWS_SECRET_ACCESS_KEY`, `AWS_PROFILE`, `AWS_CONFIG_FILE` 또는 `AWS_SHARED_CREDENTIALS_FILE`이 지정하는 AWS 프로필(그 키 또는 그 `credential_process`), 웹 ID 토큰 (`AWS_ROLE_ARN` 과 `AWS_WEB_IDENTITY_TOKEN_FILE`), Amazon ECS 및 EKS Pod Identity의 컨테이너 자격 증명 엔드포인트, 마지막으로 EC2의 인스턴스 메타데이터 서비스 (IMDSv2). 이 세 가지 중 아무것도 설정되지 않으면 OneUptime은 AWS 구성 파일을 읽지 않습니다.

### AWS 계정의 IAM 역할로 로그인

프로젝트의 Amazon SES 구성은 자신의 AWS 계정에 있는 IAM 역할로 로그인할 수 있으므로, OneUptime에 키가 저장되지 않습니다. OneUptime은 자체 AWS ID와 프로젝트의 이메일만 쓰는 외부 ID로 역할에 로그인하며, 각 세션은 한 시간 동안 유지됩니다. 역할에 위의 정책과, 그 외부 ID로 OneUptime의 AWS 계정을 들여보내는 신뢰 정책을 부여합니다.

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

구성의 **Amazon SES** 단계에서 **인증 유형** 으로 **AWS 계정의 IAM 역할** 을 고릅니다. **역할 ARN** 아래의 **AWS에서 역할 설정** 에 프로젝트의 **외부 ID** 와, OneUptime의 계정과 ID가 들어간 이 신뢰 정책이 복사할 수 있게 표시됩니다. 이것으로 역할을 만들고, 그 **역할 ARN** 과 **지역** 을 입력한 다음, 구성의 행에서 **테스트 이메일 보내기** 를 클릭합니다. 역할을 저장하면 전에 저장된 액세스 키는 삭제됩니다.

OneUptime은 역할을 통해 보내기 전에 역할을 확인하며, 다음 역할에는 절대 로그인하지 않습니다.

- 신뢰 정책이 프로젝트의 외부 ID를 요구하지 않는 역할. 역할의 ARN을 아는 모든 프로젝트가 계정을 통해 이메일을 보낼 수 있습니다. `sts:ExternalId` 조건을 추가하고 테스트 이메일을 보내면 즉시 역할을 다시 확인합니다. 확인은 하루에 한 번 정도 실행되며, 역할의 CloudTrail에 `sts:AssumeRole` 에 대한 `AccessDenied` 로 표시됩니다.
- OneUptime 자체의 AWS 계정에 있는 역할. 신뢰 정책의 내용과는 상관없습니다. 서버 자체의 메일을 서버가 실행되는 계정을 통해 보내려면 대신 [서버의 IAM 역할](#서버의-iam-역할로-로그인) 을 사용하세요.

외부 ID는 프로젝트 고유의 것이며 비밀이 아닙니다. Cloud Connect의 IAM 역할은 다른 외부 ID를 쓰므로, 한쪽을 위해 만든 역할에 다른 쪽이 로그인하는 일은 없습니다. Cloud Connect 액세스 키도 AWS 자격 증명도 없어 자체 AWS ID가 없는 서버는 어떤 역할에도 로그인할 수 없으며, 단계에 그렇게 표시됩니다.

## SendGrid

SendGrid에서 **Settings > API Keys** 를 열어 **Mail Send** 액세스 권한이 있는 키를 만들고, 보내는 주소는 Single Sender Verification으로, 또는 그 도메인은 Domain Authentication으로 인증합니다. 이 키를 **SendGrid** 단계의 **API 키** 로 입력합니다.

## Mailgun

Mailgun에서 `mg.example.com` 같은 보내는 도메인을 추가하고 인증한 다음, 그 도메인의 sending key를 만들거나 계정의 API 키를 사용합니다. **Mailgun** 단계에서 **API 키** 와 **도메인** 을 입력하고, 도메인을 만든 **지역** 을 고릅니다: Mailgun의 EU 리전에 있는 도메인이면 `EU`, 그 밖의 도메인이면 `US` 입니다. **보낸 사람 이메일** 은 그 도메인의 주소여야 합니다. 샌드박스 도메인은 승인된 받는 사람에게만 보냅니다.

## Postmark

Postmark에서 메일을 보내는 서버를 열고 **API Tokens** 탭에서 서버 API 토큰을 복사합니다. 계정 토큰으로는 보낼 수 없습니다. 이 토큰을 **Postmark** 단계의 **서버 API 토큰** 으로 입력합니다. **보낸 사람 이메일** 은 확인된 보낸 사람 서명이거나 인증된 도메인의 주소여야 합니다. Postmark가 계정을 승인하기 전까지는 자신의 도메인에 있는 주소로만 보냅니다.

## Resend

Resend의 **Domains** 에서 도메인을 추가하고 인증한 다음, **API Keys** 에서 보내기 권한이 있는 API 키를 만듭니다. 이 키를 **Resend** 단계의 **API 키** 로 입력하고, **보낸 사람 이메일** 에는 인증된 도메인의 주소를 입력합니다. Resend 자체의 테스트 도메인은 자신의 주소로만 보냅니다.

## 환경 변수로 서버의 이메일 설정하기

코드로 배포하는 자체 호스팅 서버는 손으로 설정할 것 없이 시작할 때부터 이메일을 보낼 수 있습니다. Terraform이나 OneUptime을 배포하는 도구에서 환경 변수로 이메일 설정을 지정하세요. `GLOBAL_EMAIL_SERVER_TYPE`이 설정되면 서버는 자신의 이메일을 변수가 설명하는 대로 보냅니다. Admin Dashboard의 **설정** 에서 **알림 > 이메일** 에 저장된 설정은 사용되지 않으며, 그 페이지는 이 설정을 읽기 전용으로, 각 필드를 설정하는 변수와 함께 보여 줍니다. 대신 Admin Dashboard에서 이메일을 설정하려면 `GLOBAL_EMAIL_SERVER_TYPE`을 비워 두세요. 프로젝트의 SMTP 구성에는 영향이 없습니다.

| 변수 | Helm 값 | 담는 내용 |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` 또는 `resend`. 이것이 설정되어야 OneUptime이 다른 변수를 읽습니다 |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | 모든 이메일을 보내는 주소 |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | 모든 이메일을 보내는 이름. `custom-smtp`와 `sendgrid`에는 필수 |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp`(비어 있을 때도 동일) 또는 OAuth 앱으로 Microsoft Graph를 통해 보내는 `microsoft-graph` |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | 메일 서버. 예: `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | 그 포트. 예: `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | 유효한 인증서가 있는 암호화된 연결로만 보내는 `true`, 또는 `false`(비어 있을 때도 동일) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password`(비어 있을 때도 동일), `oauth` 또는 `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | 로그인할 메일함. `oauth`에도 쓰입니다. 비밀번호와 함께 비워 두면 로그인하지 않고 보냅니다 |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password` 또는 `email.existingSecret.name`에 지정한 Secret | 그 비밀번호 |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials`(비어 있을 때도 동일) 또는 `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth 앱의 클라이언트 ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret` 또는 `email.existingSecret.name`에 지정한 Secret | 그 클라이언트 시크릿. `jwt-bearer`에서는 PEM 형식의 개인 키 |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | 그 토큰 URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | 그 scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey` 또는 `email.existingSecret.name`에 지정한 Secret | SendGrid의 API 키 |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key`(비어 있을 때도 동일) 또는 서버의 IAM 역할로 로그인하는 `server-iam-role` |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | 액세스 키 ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey` 또는 `email.existingSecret.name`에 지정한 Secret | 그 비밀 액세스 키 |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | 보낸 사람을 확인한 리전. 예: `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey` 또는 `email.existingSecret.name`에 지정한 Secret | Mailgun의 API 키 |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | 보내는 도메인. 예: `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us`(비어 있을 때도 동일) 또는 `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken` 또는 `email.existingSecret.name`에 지정한 Secret | Postmark의 서버 API 토큰 |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey` 또는 `email.existingSecret.name`에 지정한 Secret | Resend의 API 키 |

서버 유형이 읽는 변수만 사용됩니다. `custom-smtp`에는 `GLOBAL_EMAIL_SMTP_` 변수, 각 공급자에는 그 공급자 자신의 변수입니다. 설정된 다른 변수는 서버 로그와 Admin Dashboard에 사용되지 않는 변수로 표시됩니다.

Helm에서는 values의 `email` 아래에 설정합니다. Helm이 릴리스마다 저장하는 values에 비밀번호나 키가 남지 않도록, 직접 관리하는 Secret에 넣고 그 Secret을 `email.existingSecret.name`에 지정하세요. 차트는 `email.existingSecret.key`에 지정한 키에서 읽고, 지정하지 않으면 각각의 이름으로 된 키에서 읽습니다. 그 키는 `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken`, `resendApiKey`입니다.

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

차트는 `email.serverType` 없는 다른 `email` 값, 읽는 비밀번호나 키가 없는 설정, values와 Secret 양쪽에 지정된 비밀번호나 키, 설정이 아무것도 읽지 않는 Secret을 거부합니다. Terraform에서는 같은 값을 `helm_release`에 설정하고, 비밀번호나 키는 민감한 값으로 전달하세요.

Docker Compose에서는 `config.env`에서 `GLOBAL_EMAIL_` 설정을 지정한 다음, `npm run start`를 실행해 컨테이너를 다시 만드세요.

OneUptime은 시작할 때 변수를 읽습니다. 숫자가 아닌 포트나 누락된 비밀번호처럼 하나라도 잘못되면, 고칠 때까지 서버는 이메일을 보내지 않습니다. 서버 로그, Admin Dashboard의 이메일 설정, `/admin/setup`의 체크리스트가 해당 변수를 알려 줍니다. 비밀번호와 키는 절대 표시되지 않습니다. 설정을 바꾸려면 변수를 바꾸고 OneUptime을 다시 시작하세요. Admin Dashboard에서는 바꿀 수 없습니다.

## 서버가 보낸 것 확인하기

자체 호스팅 서버에서는 Admin Dashboard의 **설정 > 알림 > 이메일** 맨 아래에 **이메일 로그** 카드가 있습니다. 서버가 자체 설정으로 보낸 메일 중 어떤 프로젝트에도 속하지 않는 메일(비밀번호 재설정, 로그인 링크, 초대 등)과 보내지 못한 모든 메일(프로젝트의 메일 포함)을 보여 줍니다. 누구에게, 언제, 무엇을 보냈는지와 메일 서비스가 어떻게 응답했는지 알 수 있습니다.

- 보내지 못한 메일만 보려면 **실패한 메일만** 을 켭니다.
- 보낸 프로젝트의 메일은 여기가 아니라 그 프로젝트의 로그에 있습니다. 프로젝트 자체 메일 서버로 보낸 메일은 여기에 나오지 않습니다.
- 비밀번호 재설정이나 로그인 링크는 가진 사람 누구나 들어오게 하므로, 로그는 메시지 본문을 저장하지 않습니다. 제목에 있는 링크는 `[link]` 로 저장됩니다.
- 마스터 관리자만 읽을 수 있습니다. 각 메일은 30일 동안 보관됩니다.

## 반송과 스팸 신고 읽기

메일 서비스가 이메일을 받았다고 해서 이메일이 도착한 것은 아닙니다. 주인이 떠난 뒤 삭제된 메일함은 나중에 이메일을 반송하고, 더 이상 상태 페이지 이메일을 원하지 않는 구독자는 이메일을 스팸으로 표시합니다. 서버의 메일 서비스가 OneUptime을 가리키게 하면 OneUptime이 둘 다 읽습니다:

- 프로젝트의 **이메일 로그** 에 있는 그 이메일의 행이 **성공** 에서 **전달됨**, 받는 사람의 메일 서버가 답한 내용과 함께 **반송됨**, 또는 **스팸으로 표시됨** 으로 바뀝니다.
- 반송된 주소는 **설정 > 알림 > 이메일** 의 **메일 서버가 거부한 주소** 에 추가되고, 그 주소로 보낸 이메일이 전달되면 빠집니다.
- **OneUptime 상태 > 전달** 은 각 반송을 SMTP 응답 코드와 함께 전달되지 않은 이메일로 셉니다.
- **설정 > 알림 > 이메일** 의 **반송 및 스팸 신고** 카드에는 지난 24시간의 반송률과 신고율이 표시됩니다. OneUptime 상태는 Amazon SES가 계정을 검토하는 비율인 신고율 0.1% 초과나 반송률 5%(반송 5건 이상)에서 경고하고, SES가 계정을 일시 중지해 모든 이메일이 실패할 수 있는 0.5%와 10%에서는 고치라고 알려 줍니다.

서버 자체의 메일 서비스만 읽습니다. 프로젝트 자체의 메일 서버나 Microsoft Graph를 통해 보냈거나, 이 설정을 하기 전에 보낸 이메일은 **성공** 으로 남습니다. 메일함이 가득 찬 경우 같은 일시적 반송은 읽지 않습니다. 메일 서비스가 다시 시도하기 때문입니다.

설정하려면 카드의 **이벤트 URL** 에서 `https://oneuptime.example.com/api/notification/email/events/sendgrid` 같은 메일 서비스의 주소를 복사한 다음:

| 메일 서비스 | 메일 서비스에서 할 일 | **이메일 이벤트 편집** 에 저장할 것 |
| --- | --- | --- |
| Amazon SES | SNS 주제를 만들고, 자격 증명이나 구성 세트의 반송, 신고, 전달 알림을 그 주제로 보내세요. 먼저 여기에 주제의 ARN을 저장한 다음, HTTPS로 주소를 주제에 구독하세요. OneUptime이 구독을 확인합니다. | **Amazon SNS 주제 ARN** 에 넣는 주제의 ARN. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: 주소를 Post URL로 넣고 Delivered, Bounced, Spam Reports를 고른 뒤 **Signed Event Webhook Requests** 를 켜세요. | SendGrid가 보여 주는 **Verification Key**. |
| Mailgun | **Sending > Webhooks**: Delivered Messages, Permanent Failure, Spam Complaints에 주소를 넣으세요. | **HTTP webhook signing key**. |
| Postmark | 서버의 **Webhooks**: Delivery, Bounce, Spam Complaint에 `https://name:password@oneuptime.example.com/...`처럼 직접 정한 사용자 이름과 비밀번호를 넣은 주소를 넣으세요. | 같은 사용자 이름과 비밀번호. |
| Resend | **Webhooks**: `email.delivered`, `email.bounced`, `email.complained`에 주소를 넣으세요. | `whsec_`로 시작하는 웹훅의 **Signing Secret**. |

저장한 값으로 서명되지 않은 이벤트는 거부되며, 아무것도 저장하지 않은 메일 서비스의 이벤트도 모두 거부됩니다. 서버 로그에 1분에 한 번 그 이유가 나옵니다. Mailgun의 서명 키, Resend의 서명 시크릿, Postmark 비밀번호는 암호화되어 저장됩니다. SendGrid의 확인 키는 공개 키이고, 주제의 ARN은 비밀이 아닙니다.

## 이메일이나 프로브가 멈추면 알림 받기

서버의 이메일이 작동을 멈추거나, 모든 글로벌 프로브가 보고를 멈추거나, 글로벌 프로브가 지연되거나(모니터 확인이나 네트워크 디바이스 폴링이 설정보다 덜 자주 일어나면), App 레플리카가 프로브에 작업을 넘기지 않게 되면(몇 분 동안 프로브의 작업 요청 대부분에 사용 중이라고 응답하면), OneUptime은 마스터 관리자에게 알리고 다시 정상이 되면 한 번 더 알립니다. 프로브가 모두 사용자 지정 프로브인 서버도 App 레플리카에 대한 알림을 받습니다. 같은 페이지의 **중단 알림** 카드에서 어디로 보낼지 고릅니다.

- **마스터 관리자 기기로 푸시** 는 마스터 관리자가 OneUptime 앱에 로그인한 모든 기기로 푸시 알림을 보냅니다. 끄기 전까지 켜져 있습니다.
- **이 번호로 SMS 보내기** 는 서버 자체 SMS 설정으로 SMS를 보냅니다.
- **관리자 알림 이메일**은 이메일 자체에 관한 것을 제외한 모든 것을 받습니다.
- 이 중 어느 것도 메시지를 받지 않으면(예: 푸시가 아직 어떤 기기에도 닿지 않는 새 서버), 이메일에 관한 것이 아닌 한 각 마스터 관리자 자신의 이메일 주소로 보냅니다.

메시지는 멈춘 채널로는 절대 보내지 않으므로, 이메일에 관한 메시지는 이메일로 보내지 않으며 서버가 지금 보낼 수 없는 채널로도 보내지 않습니다. 변경은 각각 한 시간에 한 번까지 알리고, 계속 고장 난 상태인 것은 얼마나 오래되었는지와 함께 하루에 한 번 알립니다. 프로젝트 멤버에게는 절대 알리지 않습니다.

App 레플리카에 대한 알림은 레플리카의 이름, 프로브에 작업을 넘기지 않은 지 얼마나 되었는지, 몇 개의 프로브에 넘기지 않았는지를 알려 줍니다. 다시 작업을 나눠 준다는 알림은 30분 동안 어떤 레플리카도 작업을 거절하지 않았을 때만 보내므로, 멈췄다 다시 시작하기를 되풀이하는 레플리카는 한 번만 알립니다. 관리자 대시보드의 OneUptime 상태는 그 레플리카들을 **프로브 작업 분배**에 시작된 시각과 함께, 사용자의 시간대와 시간 형식으로 보여 줍니다.

켜져 있는 [사용자 지정 알림 채널](/docs/self-hosted/custom-notification-channels#채널이-전달을-멈추면)이 호출 전달을 멈출 때도 **관리자 알림 이메일**을 포함해 알리며, 채널이 다시 전달하면 한 번 더 알립니다. 메시지에는 채널과 그 이유(예: HTTP 503)가 나오며, URL은 절대 나오지 않습니다.

글로벌 Runner가 하트비트를 멈출 때도 OneUptime은 같은 방식으로 알립니다. 메시지에는 오프라인이 된 Runner의 이름이나 오프라인이 된 Runner의 수, 그리고 런북 단계가 다른 글로벌 Runner에서 계속 실행되는지가 나옵니다. 글로벌 Runner는 5분 동안 하트비트가 없으면 오프라인으로 간주되며, OneUptime 자체가 중단된 시간은 세지 않습니다. 다시 하트비트를 보내면 돌아온 것으로 간주하는데, 빨라도 오프라인이 된 지 6분 뒤이므로 멈췄다 다시 시작하기를 되풀이하는 Runner는 한 번만 알립니다. [글로벌 Runner가 하트비트를 멈추면](/docs/runbooks/agents#글로벌-runner가-하트비트를-멈추면)을 참고하세요.

다른 글로벌 프로브는 아직 보고하는데 한 글로벌 프로브가 보고를 멈출 때도 OneUptime은 같은 방식으로 알리고, 모두 다시 보고하면 한 번 더 알립니다. 메시지에는 프로브의 이름, 보고하지 않은 지 얼마나 되었는지, 그 프로브의 모니터 중 다른 프로브가 검사하지 않는 모니터가 몇 개인지가 나옵니다. 글로벌 프로브는 3분 동안 보고하지 않으면 멈춘 것으로 간주되며, OneUptime 자체가 중단된 시간은 세지 않습니다. 각 프로브는 멈출 때 한 번, 멈춘 상태가 이어지는 동안 하루에 한 번 알립니다. 어떤 모니터도 쓰지 않으면서 30일 넘게 멈춰 있는 프로브는 아예 알리지 않습니다. Admin Dashboard의 OneUptime 상태에는 각 프로브가 마지막으로 보고한 시각이 사용자의 시간대와 시간 형식으로 나옵니다. [연결이 끊긴 프로브 진단](/docs/probe/custom-probe#연결이-끊긴-프로브-진단)를 참고하세요.

서버 자체의 SMS, 전화, 푸시 알림, WhatsApp, Telegram이 나가지 않게 될 때도 알리며, 멈춘 채널로는 알리지 않습니다. SMS나 전화에 관한 메시지에는 Twilio의 오류 코드와 그 의미가 나옵니다.

백업이 실패하거나 일주일 동안 백업이 만들어지지 않은 경우에도 Admin Dashboard의 **서버 설정**에 표시되는 대로 알리며, OneUptime 상태가 찾아낸 다른 수정할 항목도 알립니다. 두 번의 확인에서 발견되면 한 번, 계속되는 동안 하루에 한 번, 해결되면 얼마나 지속되었는지와 함께 한 번 알립니다. 엔터프라이즈 에디션의 예약된 백업이 멈추면 메시지에 그 이유가 담기며, 마스터 관리자가 끈 경우에는 매일이 아니라 한 번만 보냅니다. 용량 이메일이 이미 모든 마스터 관리자에게 알린 내용은 다시 이메일로 보내지 않습니다.

카드의 선택 항목 아래에는 알리는 모든 것, 마지막으로 알린 시각, 다음 메시지가 갈 곳이 나열됩니다. 푸시가 닿는 기기 수를 알려 주며, 이메일이 멈췄을 때 아무도 알림을 받지 못하게 되면 경고합니다. **테스트 보내기**는 고른 모든 방법으로 테스트를 보내고 각 방법의 결과를 알려 줍니다.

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

## 문제 해결

테스트 이메일을 보내지 못하면 그 이유가 표시됩니다. 그 밖의 메일은 **프로젝트 설정 > 알림 > 알림 로그** 의 **이메일** 탭을 열고 해당 행에서 **상태 메시지 보기** 를 선택하세요.

:::details "Amazon SES needs a verified identity in …"
**보낸 사람 이메일** 이나 그 도메인이 구성에 설정된 리전에서 확인되지 않았거나, 계정이 SES 샌드박스에 있는데 받는 사람이 확인되지 않았습니다. 그 리전에서 확인하거나 프로덕션 액세스를 요청하세요.
:::

:::details "Amazon SES does not recognize the access key" 또는 "did not accept the request's signature"
**액세스 키 ID** 와 그 키가 IAM에서 활성 상태인지, **비밀 액세스 키** 가 그 키와 함께 만든 것인지 확인하세요. 서버의 시계가 틀려도 서명이 거부됩니다.
:::

:::details "The access key may not send with Amazon SES"
IAM 사용자의 정책이 자격 증명에 대한 `ses:SendEmail` 을 허용하지 않습니다. 위의 정책을 추가하세요.
:::

:::details "This server has no AWS credentials"
서버는 IAM 역할로 로그인하지만 AWS가 자격 증명을 주지 않습니다. [서버의 IAM 역할로 로그인](#서버의-iam-역할로-로그인) 에 나온 대로 역할로 실행한 다음, OneUptime의 파드나 작업을 다시 시작하세요. 파드는 시작할 때 역할의 설정을 받습니다. Amazon EC2의 Docker에서는 인스턴스 메타데이터의 홉 제한이 너무 낮을 때도 메시지가 알려 줍니다.
:::

:::details "This server's IAM role may not send with Amazon SES" 또는 "did not let this server assume the role"
역할의 정책이 자격 증명에 대한 `ses:SendEmail` 을 허용하지 않습니다. 위의 정책을 추가하세요. 또는 Amazon EKS에서 역할의 신뢰 정책이 클러스터의 OIDC 공급자와 OneUptime 서비스 계정에 대한 `sts:AssumeRoleWithWebIdentity` 를 허용하지 않습니다.
:::

:::details "This role lets OneUptime sign in without this config's external ID" 또는 "This role is in this OneUptime's own AWS account"
[AWS 계정의 IAM 역할로 로그인](#aws-계정의-iam-역할로-로그인) 에서 설명하듯이 OneUptime은 이 역할을 통해 보내지 않습니다. 구성의 **AWS에서 역할 설정** 에 표시되는 `sts:ExternalId` 조건을 역할의 신뢰 정책에 추가하거나 자신의 AWS 계정에 역할을 만든 다음, 테스트 이메일을 보내세요.
:::

:::details "Mailgun has no domain … in its US region"
도메인이 구성에서 보내는 리전에 없습니다. **도메인** 을 확인하고, 도메인을 EU 리전에서 만들었다면 **지역** 을 `EU` 로 설정하세요.
:::

:::details "is not a confirmed sender signature in Postmark" 또는 "is not a verified domain in Resend"
공급자의 대시보드에서 **보낸 사람 이메일** 을 보낸 사람으로 확인하거나 그 도메인을 인증하세요.
:::

:::details "did not accept the API key" 또는 "did not accept the server API token"
구성의 키를 확인하세요. SendGrid의 키에는 Mail Send 액세스 권한이 필요하고, Mailgun의 sending key는 자신의 도메인에서만 작동하며, Postmark에는 서버의 토큰이 필요하고, Resend의 키에는 보내기 권한이 필요합니다.
:::

## 다음 단계

:::cards
- [SMTP](/docs/emails/smtp): 대신 자체 메일 서버나 Microsoft 365를 통해 보냅니다.
- [구독자 및 공지](/docs/status-pages/subscribers): 프로젝트의 SMTP 구성으로 상태 페이지 구독자에게 메일을 보냅니다.
:::
