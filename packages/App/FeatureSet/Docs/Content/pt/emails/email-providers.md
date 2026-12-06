# Provedores de e-mail

Envie o e-mail do OneUptime pela API HTTPS de um provedor de e-mail em vez de um servidor SMTP: Amazon SES, SendGrid, Mailgun, Postmark ou Resend. Um projeto escolhe um deles para uma configuração SMTP, e uma instalação auto-hospedada pode enviar todo o seu próprio e-mail por um deles. A API é acessada por HTTPS na porta 443, então o e-mail continua saindo de redes que bloqueiam as portas SMTP, e a chave de cada provedor é guardada criptografada.

:::cards
- [Amazon SES](#amazon-ses): Uma chave de acesso do IAM, uma função do IAM da sua conta da AWS ou a própria função do IAM do servidor, e a região em que o seu remetente foi verificado.
- [SendGrid](#sendgrid): Uma chave de API com acesso Mail Send.
- [Mailgun](#mailgun): Uma chave de API, o domínio de envio e a região dele.
- [Postmark](#postmark): O token de API do servidor.
- [Resend](#resend): Uma chave de API com acesso de envio.
- [Variáveis de ambiente](#definir-o-e-mail-do-servidor-com-variáveis-de-ambiente): Defina o e-mail de um servidor auto-hospedado pelos values do Helm ou pelo `config.env`.
- [Solução de problemas](#solução-de-problemas): O que significa a recusa de cada provedor.
:::

## Escolher um provedor

:::tabs
@tab Projeto
Em **Configurações do projeto > Notificações > Canais de notificação**, abra **Mais configurações** e clique em **Criar: Configuração SMTP** no cartão **Configurações SMTP Personalizadas**. Na etapa **Provedor**, informe um **Nome** e escolha o provedor. A etapa seguinte pede as configurações desse provedor, e a etapa **Remetente**, o **E-mail de origem** e o **Nome de origem**. Depois que a configuração é salva, **Enviar e-mail de teste** na linha dela verifica se funciona.
@tab Instância auto-hospedada
No Admin Dashboard, abra **Configurações** e depois **Notificações > E-mails**. No cartão **Configurações do servidor de e-mail**, clique em **Editar servidor** e escolha o provedor como **Tipo de servidor de e-mail**. O cartão do provedor aparece abaixo, como **Configurações Amazon SES**: clique no botão de edição dele, como **Editar Amazon SES**, e preencha as configurações do provedor e a etapa **Remetente**. Enquanto faltar algo, o cartão diz o que falta, e cada e-mail é recusado com a configuração que ainda precisa ser preenchida. Um servidor implantado a partir de código pode defini-las com variáveis de ambiente: veja [Definir o e-mail do servidor com variáveis de ambiente](#definir-o-e-mail-do-servidor-com-variáveis-de-ambiente).
:::

| Provedor | O que informar | Para onde o OneUptime envia |
| --- | --- | --- |
| Amazon SES | ID da chave de acesso, Chave de acesso secreta, Região | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | Chave de API | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | Chave de API, Domínio, Região | `https://api.mailgun.net` ou `https://api.eu.mailgun.net` |
| Postmark | Token de API do servidor | `https://api.postmarkapp.com/email` |
| Resend | Chave de API | `https://api.resend.com/emails` |

Cada e-mail é enviado com a sua parte em texto e com as suas imagens (o logotipo do OneUptime, capturas de tela) como anexos embutidos. Quando um provedor limita a velocidade de envio, ou falha do lado dele, o OneUptime tenta de novo depois da espera que o provedor pede; qualquer outra recusa fica guardada nos logs de notificação, com o que o provedor respondeu.

## Amazon SES

:::steps
### Verificar o remetente

No [console do Amazon SES](https://console.aws.amazon.com/ses/), na região de onde você vai enviar, verifique em **Identities** o endereço de onde você envia ou o domínio dele. Enquanto a sua conta estiver no sandbox do SES, verifique também cada destinatário, ou solicite acesso de produção.

### Criar uma chave de acesso

Crie um usuário do IAM para o OneUptime com uma política que permita `ses:SendEmail` na sua identidade e depois crie uma chave de acesso para ele:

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

Uma instalação auto-hospedada na AWS pode dispensar a chave e [entrar com a função do IAM do servidor](#entrar-com-a-função-do-iam-do-servidor), com a mesma política. A configuração de um projeto também pode dispensá-la e [entrar com uma função do IAM da sua conta da AWS](#entrar-com-uma-função-do-iam-da-sua-conta-da-aws).

### Preencher a etapa Amazon SES

Deixe **Chave de acesso** como **Tipo de autenticação** e informe o **ID da chave de acesso**, a **Chave de acesso secreta** e a **Região** em que a sua identidade foi verificada, como `us-east-1`.
:::

### Entrar com a função do IAM do servidor

Uma instalação auto-hospedada pode enviar os próprios e-mails como uma função do IAM, sem nenhuma chave de acesso armazenada no OneUptime: na AWS, a função que a AWS dá ao servidor; em qualquer outro lugar, uma função em que ele entra com o IAM Roles Anywhere. As credenciais expiram em poucas horas, e o OneUptime obtém novas antes disso. Isso vale só para os e-mails do próprio servidor: a função do servidor é a identidade da AWS do próprio servidor, não a de um projeto. A configuração do Amazon SES de um projeto entra com uma chave de acesso, ou com [uma função do IAM da sua conta da AWS](#entrar-com-uma-função-do-iam-da-sua-conta-da-aws).

Dê à função a política acima e depois execute o OneUptime com ela:

:::tabs
@tab Amazon EKS
Com funções do IAM para contas de serviço, crie a função com uma política de confiança para o provedor OIDC do seu cluster e faça o chart do Helm criar uma conta de serviço com o ARN da função. Os pods app e worker do OneUptime são executados com ela:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Com o EKS Pod Identity, crie em vez disso uma associação do Pod Identity entre a função e essa conta de serviço, e deixe a anotação de fora.
@tab Amazon ECS
Defina a função como a **Task role** da definição de tarefa do OneUptime.
@tab Amazon EC2
Anexe a função à instância como o perfil de instância dela. Com o OneUptime no Docker na instância, aumente o limite de saltos dos metadados da instância para 2, para que os contêineres possam alcançá-los:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Fora da AWS, nos seus próprios servidores ou em outra nuvem, o servidor entra como uma função pelo IAM Roles Anywhere, que troca um certificado X.509 pelas credenciais da função. No IAM Roles Anywhere, crie um trust anchor para a sua autoridade certificadora e um perfil para a função. Depois, coloque o auxiliar de credenciais da AWS, `aws_signing_helper`, em uma pasta com o certificado, a chave privada dele e um arquivo de configuração da AWS cujo perfil execute o auxiliar como seu `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Com o Docker Compose, monte a pasta como somente leitura e indique o arquivo e o perfil em `docker-compose.override.yml`, ao lado de `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Com o chart do Helm, monte a configuração, o certificado e a chave dele a partir de um Secret com `extraVolumes` e `extraVolumeMounts`, defina `AWS_CONFIG_FILE` e `AWS_PROFILE` com `extraEnv` e coloque o auxiliar em uma imagem construída sobre a do OneUptime: um Secret comporta no máximo 1 MB. O OneUptime executa o auxiliar sem shell, pelo caminho completo, por no máximo 30 segundos e somente a partir de um arquivo de configuração que ele não consegue alterar: um arquivo em que ele poderia escrever é recusado.
:::

Depois, no Admin Dashboard, clique em **Editar Amazon SES**, escolha **Função do IAM deste servidor** como **Tipo de autenticação** e informe a **Região**. Ao salvar, qualquer chave de acesso armazenada antes é removida.

O OneUptime procura as credenciais do servidor onde os SDKs da AWS procuram, nesta ordem: `AWS_ACCESS_KEY_ID` e `AWS_SECRET_ACCESS_KEY` no seu ambiente, o perfil da AWS que `AWS_PROFILE`, `AWS_CONFIG_FILE` ou `AWS_SHARED_CREDENTIALS_FILE` indica (as chaves dele ou o `credential_process` dele), um token de identidade web (`AWS_ROLE_ARN` e `AWS_WEB_IDENTITY_TOKEN_FILE`), o endpoint de credenciais de contêiner do Amazon ECS e do EKS Pod Identity e, por fim, o serviço de metadados de instância do EC2 (IMDSv2). Sem nenhuma das três definida, o OneUptime não lê nenhum arquivo de configuração da AWS.

### Entrar com uma função do IAM da sua conta da AWS

A configuração do Amazon SES de um projeto pode entrar com uma função do IAM da sua própria conta da AWS, de modo que nenhuma chave fica armazenada no OneUptime. O OneUptime entra na função com a própria identidade da AWS e um ID externo que só os e-mails do seu projeto usam, e cada sessão dura uma hora. Dê à função a política acima e uma política de confiança que deixe a conta da AWS do OneUptime entrar com esse ID externo:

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

Na etapa **Amazon SES** da configuração, escolha **Função do IAM na sua conta da AWS** como **Tipo de autenticação**. Abaixo do **ARN da função**, **Configurar a função na AWS** mostra o **ID externo** do seu projeto e esta política de confiança com a conta do OneUptime e o seu ID, pronta para copiar. Crie a função com ela, informe o **ARN da função** dela e a **Região**, e então clique em **Enviar e-mail de teste** na linha da configuração. Salvar a função remove qualquer chave de acesso armazenada antes.

O OneUptime verifica a função antes de enviar por ela, e nunca entra em:

- Uma função cuja política de confiança não exige o ID externo do seu projeto: qualquer projeto que conheça o ARN dela poderia enviar e-mails pela sua conta. Adicione a condição `sts:ExternalId` e envie um e-mail de teste, que verifica a função de novo na hora. A verificação acontece cerca de uma vez por dia, e aparece no CloudTrail da função como um `AccessDenied` para `sts:AssumeRole`.
- Uma função da conta da AWS do próprio OneUptime, diga o que disser a política de confiança dela. Para enviar os e-mails do próprio servidor pela conta em que ele roda, use [a função do IAM do servidor](#entrar-com-a-função-do-iam-do-servidor).

O ID externo é do seu projeto, e não é um segredo. As funções do IAM do Cloud Connect usam outro, então uma função criada para um nunca é usada pelo outro. Um servidor sem identidade da AWS própria, nem chave de acesso do Cloud Connect nem credenciais da AWS, não consegue entrar em nenhuma função, e a etapa diz isso.

## SendGrid

No SendGrid, abra **Settings > API Keys**, crie uma chave com acesso **Mail Send** e verifique o endereço de onde você envia (Single Sender Verification) ou o domínio dele (Domain Authentication). Informe a chave como **Chave de API** na etapa **SendGrid**.

## Mailgun

No Mailgun, adicione e verifique o seu domínio de envio, como `mg.example.com`, e depois crie uma chave de envio para ele, ou use a chave de API da sua conta. Na etapa **Mailgun**, informe a **Chave de API** e o **Domínio**, e escolha a **Região** em que o domínio foi criado: `EU` para um domínio na região europeia do Mailgun, `US` para os demais. O **E-mail de origem** precisa ser um endereço desse domínio. Um domínio sandbox só envia para os destinatários autorizados dele.

## Postmark

No Postmark, abra o servidor que envia, depois a aba **API Tokens** dele, e copie o token de API do servidor: um token da conta não envia. Informe-o como **Token de API do servidor** na etapa **Postmark**. O **E-mail de origem** precisa ser uma assinatura de remetente confirmada, ou um endereço de um domínio verificado. Até o Postmark aprovar a sua conta, ele só envia para endereços do seu próprio domínio.

## Resend

No Resend, adicione e verifique o seu domínio em **Domains** e depois crie uma chave de API com acesso de envio em **API Keys**. Informe-a como **Chave de API** na etapa **Resend**, com um **E-mail de origem** do seu domínio verificado. O domínio de teste do próprio Resend só envia para o seu próprio endereço.

## Definir o e-mail do servidor com variáveis de ambiente

Um servidor auto-hospedado implantado a partir de código pode subir já enviando e-mails, sem nada para configurar à mão: defina as configurações de e-mail com variáveis de ambiente, pelo Terraform ou pelo que implanta o OneUptime. Assim que `GLOBAL_EMAIL_SERVER_TYPE` está definida, o servidor envia os próprios e-mails como as variáveis descrevem. As configurações salvas no Admin Dashboard em **Configurações** e depois **Notificações > E-mails** não são usadas, e essa página mostra estas em modo somente leitura, cada campo com a variável que o define. Deixe `GLOBAL_EMAIL_SERVER_TYPE` vazia para configurar o e-mail no Admin Dashboard. As configurações SMTP dos projetos não mudam.

| Variável | Valor do Helm | O que contém |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` ou `resend`. Só quando ela está definida o OneUptime lê as outras variáveis |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | O endereço de onde sai cada e-mail |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | O nome com que sai cada e-mail. Obrigatório para `custom-smtp` e `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (também quando vazia), ou `microsoft-graph` para enviar pelo Microsoft Graph com o aplicativo OAuth |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | O servidor de e-mail, como `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | A porta dele, como `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` para enviar só por uma conexão criptografada com um certificado válido, ou `false` (também quando vazia) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (também quando vazia), `oauth` ou `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | A caixa de correio com que entrar, também para `oauth`. Deixe-a vazia junto com a senha para enviar sem entrar |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, ou um Secret indicado em `email.existingSecret.name` | A senha dela |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (também quando vazia) ou `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | O ID do cliente do aplicativo OAuth |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, ou um Secret indicado em `email.existingSecret.name` | O segredo do cliente dele; para `jwt-bearer`, a chave privada dele no formato PEM |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | A URL do token dele |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | O scope dele |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, ou um Secret indicado em `email.existingSecret.name` | A chave de API do SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (também quando vazia), ou `server-iam-role` para entrar com a função do IAM do servidor |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | O ID da chave de acesso |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, ou um Secret indicado em `email.existingSecret.name` | A chave de acesso secreta dela |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | A região em que o seu remetente foi verificado, como `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, ou um Secret indicado em `email.existingSecret.name` | A chave de API do Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | O domínio de envio, como `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (também quando vazia) ou `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, ou um Secret indicado em `email.existingSecret.name` | O token de API do servidor do Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, ou um Secret indicado em `email.existingSecret.name` | A chave de API do Resend |

Só são usadas as variáveis que o tipo de servidor lê: as `GLOBAL_EMAIL_SMTP_` para `custom-smtp`, e as próprias de um provedor para esse provedor. O log do servidor e o Admin Dashboard indicam qualquer outra que esteja definida, como não usada.

Com o Helm, defina-as em `email` nos seus values. Para manter a senha ou a chave fora dos values que o Helm salva a cada release, coloque-a em um Secret seu e indique esse Secret em `email.existingSecret.name`. O chart a lê da chave indicada em `email.existingSecret.key` ou, se não houver, da chave com o nome dela: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` ou `resendApiKey`.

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

O chart recusa outros valores de `email` sem `email.serverType`, configurações sem a senha ou a chave que elas leem, uma senha ou chave informada tanto nos values quanto em um Secret, e um Secret do qual as configurações não leem nada. Com o Terraform, defina os mesmos valores em um `helm_release`, com a senha ou a chave como valor sensível.

Com o Docker Compose, defina as configurações `GLOBAL_EMAIL_` no `config.env` e depois execute `npm run start` para recriar os contêineres.

O OneUptime lê as variáveis ao iniciar. Se alguma estiver errada, como uma porta que não é um número ou uma senha ausente, o servidor não envia e-mails até que isso seja corrigido; o log do servidor, as configurações de e-mail do Admin Dashboard e a lista de verificação em `/admin/setup` indicam a variável. Senhas e chaves nunca são exibidas. Para mudar as configurações, altere as variáveis e reinicie o OneUptime: o Admin Dashboard não as altera.

## Ver o que o servidor enviou

Em um servidor auto-hospedado, **Configurações > Notificações > E-mails** no Admin Dashboard termina com o cartão **Registro de e-mails**. Ele lista cada e-mail que o servidor enviou pelas próprias configurações e que não pertence a nenhum projeto, como uma redefinição de senha, um link de login ou um convite, e cada e-mail que ele não conseguiu enviar, inclusive o de um projeto: para quem foi, quando, o que era e o que o serviço de e-mail respondeu.

- Ative **Somente e-mails com falha** para ver só os e-mails que não saíram.
- O e-mail de um projeto que saiu fica nos registros do próprio projeto, não aqui. Um enviado pelo servidor de e-mail próprio de um projeto nunca fica aqui.
- O registro nunca guarda a mensagem em si, porque uma redefinição de senha ou um link de login deixa entrar quem o tiver. Um link no assunto é guardado como `[link]`.
- Só os administradores master podem lê-lo. Cada e-mail é mantido por 30 dias.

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

## Ser avisado quando o e-mail ou as sondas param

Quando o e-mail do servidor deixa de funcionar, nenhuma sonda global reporta, uma sonda global fica atrasada (seus monitores são verificados, ou seus dispositivos de rede consultados, com menos frequência do que o configurado), ou as réplicas do App deixam de entregar o trabalho às sondas (recusam a maioria dos pedidos de trabalho delas por minutos), o OneUptime avisa os administradores master, e mais uma vez quando tudo volta ao normal. Um servidor cujas sondas são todas personalizadas também é avisado das réplicas do App. Escolha onde no cartão **Notificações de interrupção** da mesma página:

- **Push para os dispositivos dos administradores principais** envia uma notificação push a cada dispositivo em que um administrador master entrou no app do OneUptime. Fica ativado até você desativá-lo.
- **Enviar SMS para este número** envia um SMS pelas configurações de SMS do próprio servidor.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

Um aviso sobre as réplicas do App diz quais são, há quanto tempo recusam o trabalho às sondas e a quantas sondas. Só se avisa que voltaram a distribuir o trabalho depois que nenhuma recusou por meia hora, então uma réplica que para e volta sem parar é avisada uma vez só. A Integridade do OneUptime no Painel do administrador as lista em **Distribuição de trabalho às sondas**, com quando começou, no seu fuso horário e no seu formato de hora.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **E-mail de notificação do admin** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#diagnosticar-uma-sonda-desconectada).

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

## Solução de problemas

Um e-mail de teste que não é enviado diz o motivo. Para qualquer outro e-mail, abra a aba **E-mail** de **Configurações do projeto > Notificações > Logs de notificação** e selecione **Ver mensagem de status** na linha dele.

:::details "Amazon SES needs a verified identity in …"
O **E-mail de origem**, ou o domínio dele, não está verificado na região definida na configuração, ou a conta está no sandbox do SES e o destinatário não está verificado. Verifique-o nessa região, ou solicite acesso de produção.
:::

:::details "Amazon SES does not recognize the access key" ou "did not accept the request's signature"
Confira o **ID da chave de acesso**, se a chave está ativa no IAM e se a **Chave de acesso secreta** é a que foi criada com ela. Uma assinatura também é recusada quando o relógio do servidor está errado.
:::

:::details "The access key may not send with Amazon SES"
A política do usuário do IAM não permite `ses:SendEmail` na sua identidade. Adicione a política acima.
:::

:::details "This server has no AWS credentials"
O servidor entra com a sua função do IAM, mas a AWS não lhe dá credenciais. Execute-o com a função, como mostra [Entrar com a função do IAM do servidor](#entrar-com-a-função-do-iam-do-servidor), e depois reinicie os pods ou tarefas do OneUptime: um pod recebe as configurações da sua função quando inicia. No Docker no Amazon EC2, a mensagem também diz quando o limite de saltos dos metadados da instância está baixo demais.
:::

:::details "This server's IAM role may not send with Amazon SES" ou "did not let this server assume the role"
A política da função não permite `ses:SendEmail` na sua identidade: adicione a política acima. Ou, no Amazon EKS, a política de confiança da função não permite `sts:AssumeRoleWithWebIdentity` para o provedor OIDC do seu cluster e a conta de serviço do OneUptime.
:::

:::details "This role lets OneUptime sign in without this config's external ID" ou "This role is in this OneUptime's own AWS account"
O OneUptime não envia pela função, como explica [Entrar com uma função do IAM da sua conta da AWS](#entrar-com-uma-função-do-iam-da-sua-conta-da-aws). Adicione à política de confiança da função a condição `sts:ExternalId` que **Configurar a função na AWS** mostra na configuração, ou crie a função na sua própria conta da AWS, e então envie um e-mail de teste.
:::

:::details "Mailgun has no domain … in its US region"
O domínio não está na região para a qual a configuração envia. Confira o **Domínio** e defina a **Região** como `EU` se o domínio foi criado lá.
:::

:::details "is not a confirmed sender signature in Postmark" ou "is not a verified domain in Resend"
Confirme o **E-mail de origem** como remetente, ou verifique o domínio dele, no painel do provedor.
:::

:::details "did not accept the API key" ou "did not accept the server API token"
Confira a chave na configuração: a do SendGrid precisa de acesso Mail Send, a chave de envio do Mailgun só funciona para o próprio domínio, o Postmark precisa do token do servidor, e a do Resend precisa de acesso de envio.
:::

## Próximos passos

:::cards
- [SMTP](/docs/emails/smtp): Enviar, em vez disso, pelo seu próprio servidor de e-mail ou pelo Microsoft 365.
- [Assinantes e comunicados](/docs/status-pages/subscribers): Enviar o e-mail aos assinantes de uma página de status por uma configuração SMTP do projeto.
:::
