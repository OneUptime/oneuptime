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

## Ler devoluções e denúncias de spam

Um serviço de e-mail aceitar um e-mail não é o e-mail chegar: uma caixa de correio excluída depois que o dono saiu o devolve mais tarde, e um assinante que não quer mais os e-mails da página de status marca um como spam. Aponte o serviço de e-mail do servidor para o OneUptime e ele lê os dois:

- A linha do e-mail no **E-mail Log** do projeto dele passa de **Sucesso** para **Entregues**, **Devolvido**, com o que o servidor de e-mail do destinatário respondeu, ou **Marcado como spam**.
- Um endereço devolvido entra em **Endereços recusados pelo servidor de e-mail** em **Configurações > Notificações > E-mails**, e sai dali assim que um e-mail para ele é entregue.
- **Integridade do OneUptime > Entrega** conta cada devolução como um e-mail que não foi entregue, com o código de resposta SMTP dela.
- Quando o e-mail de um acionamento de plantão é devolvido, o acionamento é registrado como não entregue: a política de plantão pode então acionar o próximo nível na hora, e um endereço cujos últimos acionamentos foram devolvidos deixa de contar como um meio de alcançar a pessoa. Consulte [Como os níveis acionam as pessoas](/docs/on-call/escalation-rules#como-os-níveis-acionam-as-pessoas).
- O cartão **Devoluções e denúncias de spam** em **Configurações > Notificações > E-mails** mostra as taxas de devolução e de denúncia das últimas 24 horas. A Integridade do OneUptime avisa quando a taxa de denúncias passa de 0,1% ou a taxa de devoluções chega a 5% (pelo menos cinco devoluções), as taxas com que o Amazon SES revisa uma conta, e manda corrigir a 0,5% e a 10%, quando o SES pode pausar a conta e todo e-mail falha.

Só o serviço de e-mail do próprio servidor é lido. Um e-mail enviado pelo servidor de e-mail próprio de um projeto, pelo Microsoft Graph, ou antes de isto ser configurado continua como **Sucesso**. Um e-mail que o serviço de e-mail não enviou, ou que parou de tentar entregar (uma caixa de correio cheia, um endereço na lista de supressão dele), passa para **Erro**, com o motivo do serviço. Ele conta como não entregue e não como devolução, e o acionamento de plantão dele também é registrado como não entregue. Enquanto o serviço de e-mail ainda tenta, nada muda.

Para configurar, copie o endereço do serviço de e-mail em **URLs de eventos** no cartão, como `https://oneuptime.example.com/api/notification/email/events/sendgrid`, e depois:

| Serviço de e-mail | No serviço de e-mail | Salve em **Editar eventos de e-mail** |
| --- | --- | --- |
| Amazon SES | Crie um tópico do SNS e envie para ele as notificações de devolução, de denúncia e de entrega da identidade ou do conjunto de configuração. Em um conjunto de configuração, escolha também **Rejects**. Salve o ARN dele aqui primeiro e depois inscreva o endereço no tópico por HTTPS: o OneUptime confirma a inscrição. | O ARN do tópico, em **ARNs de tópicos do Amazon SNS**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: o endereço como a Post URL, com Delivered, Bounced, Dropped e Spam Reports, e **Signed Event Webhook Requests** ativado. | A **Verification Key** que o SendGrid mostra. |
| Mailgun | **Sending > Webhooks**: o endereço para Delivered Messages, Permanent Failure e Spam Complaints. | A **HTTP webhook signing key**. |
| Postmark | Os **Webhooks** do servidor: o endereço com um nome de usuário e uma senha seus nele, como `https://name:password@oneuptime.example.com/...`, para Delivery, Bounce e Spam Complaint. | O mesmo nome de usuário e a mesma senha. |
| Resend | **Webhooks**: o endereço, para `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` e `email.complained`. | O **Signing Secret** do webhook, que começa com `whsec_`. |

Um evento que não está assinado com o que você salvou é recusado, assim como todo evento de um serviço de e-mail sem nada salvo: o log do servidor diz por quê, uma vez por minuto. A chave de assinatura do Mailgun, o segredo de assinatura do Resend e a senha do Postmark são armazenados criptografados. A chave de verificação do SendGrid é uma chave pública, e o ARN de um tópico não é um segredo.

## Ser avisado quando o e-mail ou as sondas param

Quando o e-mail do servidor deixa de funcionar, nenhuma sonda global reporta, uma sonda global fica atrasada (seus monitores são verificados, ou seus dispositivos de rede consultados, com menos frequência do que o configurado), ou as réplicas do App deixam de entregar o trabalho às sondas (recusam a maioria dos pedidos de trabalho delas por minutos), o OneUptime avisa os administradores master, e mais uma vez quando tudo volta ao normal. Um servidor cujas sondas são todas personalizadas também é avisado das réplicas do App. Escolha onde no cartão **Notificações de interrupção**, em **Integridade do OneUptime** no Admin Dashboard:

- **Push para os dispositivos dos administradores principais** envia uma notificação push a cada dispositivo em que um administrador master entrou no app do OneUptime. Fica ativado até você desativá-lo.
- **Enviar SMS para este número** envia um SMS pelas configurações de SMS do próprio servidor.
- O **E-mail de notificação do admin** fica sabendo de tudo, menos do próprio e-mail.
- Quando nenhum desses aceita uma mensagem, como em um servidor novo cujo push ainda não alcança nenhum dispositivo, o endereço de e-mail de cada administrador mestre a recebe, a menos que ela seja sobre o e-mail.

Uma mensagem nunca passa pelo canal que parou, então uma mensagem sobre o e-mail nunca vai por e-mail, e nunca por um canal pelo qual o servidor não consegue enviar agora. Que algo voltou a funcionar é avisado na próxima verificação do OneUptime, em até 5 minutos. Qualquer outra mudança espera até passar uma hora desde a última mensagem sobre a mesma coisa, e algo que continua quebrado é avisado uma vez por dia, com há quanto tempo. Os membros de um projeto só são avisados quando o projeto deles está adicionado em **Destinos de alerta**, abaixo.

Um aviso sobre as réplicas do App diz quais são, há quanto tempo recusam o trabalho às sondas e a quantas sondas. Só se avisa que voltaram a distribuir o trabalho depois que nenhuma recusou por meia hora, então uma réplica que para e volta sem parar é avisada uma vez só. A Integridade do OneUptime no Painel do administrador as lista em **Distribuição de trabalho às sondas**, com quando começou, no seu fuso horário e no seu formato de hora.

Um [canal de notificação personalizado](/docs/self-hosted/custom-notification-channels#quando-um-canal-para-de-entregar) que está ativado e para de entregar acionamentos também é avisado, inclusive pelo **E-mail de notificação do admin**, e mais uma vez quando os canais voltam a entregar. A mensagem nomeia o canal e o motivo, como HTTP 503, nunca a URL dele.

O OneUptime também os avisa, da mesma forma, quando um Runner global para de enviar heartbeats. A mensagem nomeia o que ficou offline, ou diz quantos ficaram, e se as etapas de runbook ainda rodam em outro Runner global. Um Runner global conta como offline quando não envia heartbeat há 5 minutos, nunca pelos minutos em que o próprio OneUptime ficou fora do ar, e como de volta quando envia heartbeat de novo, no mínimo 6 minutos depois de ficar offline, então um que fica parando e voltando é avisado uma vez. Veja [Quando um Runner global para de enviar heartbeats](/docs/runbooks/agents#quando-um-runner-global-para-de-enviar-heartbeats).

O OneUptime também os avisa, da mesma forma, quando uma sonda global para de reportar enquanto outra ainda reporta, e mais uma vez quando todas voltam a reportar. A mensagem nomeia a sonda, diz há quanto tempo ela não reporta e quantos dos monitores dela nenhuma outra sonda verifica. Uma sonda global conta como parada quando não reporta há 3 minutos, nunca pelos minutos em que o próprio OneUptime ficou fora do ar, e cada uma é nomeada uma vez quando para, e depois uma vez por dia enquanto continua parada. Uma que nenhum monitor usa e que parou há mais de 30 dias não é avisada. A Integridade do OneUptime no Admin Dashboard nomeia cada uma, com quando ela reportou pela última vez, no seu fuso horário e no seu formato de hora. Veja [Diagnosticar uma sonda desconectada](/docs/probe/custom-probe#diagnosticar-uma-sonda-desconectada).

O SMS, as chamadas telefônicas, as notificações push, o WhatsApp e o Telegram do próprio servidor também são avisados quando deixam de sair, nunca pelo que parou. Uma mensagem sobre SMS ou chamadas dá o código de erro do Twilio e o que ele significa.

O app do Slack e o app do Microsoft Teams do próprio servidor também são avisados quando um deles para de funcionar para todos os projetos, por exemplo quando o Slack recusa o client ID ou o secret do app do Slack, ou quando o client secret do app do Microsoft Teams expirou. Só é avisado um app que já funcionou: um que não foi configurado, que foi configurado só em parte ou que nunca funcionou continua sendo uma descoberta na Integridade do OneUptime. A mensagem diz o que parou o app, nunca um secret, e outra diz quando ele volta a funcionar. Veja [Quando a Integridade do OneUptime diz que o app do Slack não funciona](/docs/self-hosted/slack-integration#quando-a-integridade-do-oneuptime-diz-que-o-app-do-slack-não-funciona) e [Quando a Integridade do OneUptime diz que o app do Microsoft Teams não funciona](/docs/self-hosted/microsoft-teams-integration#quando-a-integridade-do-oneuptime-diz-que-o-app-do-microsoft-teams-não-funciona).

Um backup que falha, ou nenhum feito em uma semana, também é avisado, como diz a **Configuração do servidor** no Admin Dashboard, assim como qualquer outra coisa que a Integridade do OneUptime encontre para corrigir: depois que duas verificações a viram, uma vez por dia enquanto continuar, e uma vez quando for corrigida, com quanto tempo durou. Quando os backups agendados da Edição Enterprise param, a mensagem diz por quê, e quando um administrador mestre os desativou, ela é enviada uma vez, não todo dia. O que um e-mail de capacidade já disse a todos os administradores mestres não é enviado a eles de novo por e-mail.

Abaixo das escolhas, o cartão lista tudo o que ele avisa, quando avisou pela última vez e para onde vai a próxima mensagem dele. Ele diz quantos dispositivos o push alcança, e avisa quando ninguém seria avisado de que o e-mail parou. **Enviar teste** envia um teste por cada forma escolhida e diz o que cada uma fez.

Quando o próprio OneUptime para, ou o PostgreSQL dele, nenhuma notificação de interrupção é enviada. Para saber disso, [faça com que ele envie um heartbeat](/docs/self-hosted/monitor-oneuptime#antes-de-começar) para outro OneUptime ou para o OneUptime Cloud.

### Um resumo semanal

Nas manhãs de segunda-feira, entre 08:00 e 09:00 no horário do servidor, cada administrador mestre e o **E-mail de notificação do admin** recebem um e-mail que resume a semana da Integridade do OneUptime:

- a pontuação de integridade de cada dia: a parcela das verificações dele sem nada a corrigir;
- o que ainda está aberto, e o que abriu e foi resolvido na semana, primeiro o que precisa de correção e depois o que dura mais: cinco deles, cada um com um link para a página onde é corrigido, e um link para a Integridade do OneUptime para o resto;
- o que se esgota em até 30 dias no ritmo atual, como um disco do ClickHouse ou a memória do Valkey;
- uma versão mais nova do OneUptime, quando houver uma.

Ele só é enviado quando há algo a dizer: uma semana sem nada aberto, nada que abriu ou foi resolvido e nada se esgotando não envia nada. Para pará-lo, desative **Resumo semanal de integridade** no cartão **Notificações de interrupção**. Até que um administrador mestre escolha, ele fica ativado num servidor auto-hospedado e desativado no OneUptime Cloud.

### Enviá-las também para outro lugar

Em **Destinos de alerta**, abaixo do cartão **Notificações de interrupção**, adicione até 10 lugares para onde cada notificação de interrupção também vai, para que as pessoas que cuidam do OneUptime fiquem sabendo onde já trabalham:

- **Webhook**: cada evento é enviado por POST como JSON para a URL, assinado com um segredo compartilhado. Veja [Os eventos de um webhook](#os-eventos-de-um-webhook).
- **Slack** e **Microsoft Teams**: o webhook de entrada de um canal, ou a URL de um fluxo de trabalho do Teams que publica em um. A mensagem diz o que o e-mail diz, com links para a Integridade do OneUptime e para o guia.
- **PagerDuty**: a chave de integração da Events API v2 de um serviço, na região US ou EU. Cada ocorrência abre um incidente, resolvido quando ela termina.
- **Opsgenie**: a chave da integração de API de uma equipe, na região US ou EU. Cada ocorrência abre um alerta, fechado quando ela termina.
- **Outro OneUptime ou o OneUptime Cloud**: a URL dele e uma chave de API do projeto em que os alertas são abertos.
- **Um projeto neste servidor**.

Um destino é avisado do que precisa ser corrigido, e de quando terminou. O aviso de que um limite está próximo, como um disco 80% cheio, vai apenas para os administradores mestres, por e-mail.

Prefira outro OneUptime ou o OneUptime Cloud a um projeto neste servidor. Quando este servidor cai, um projeto nele cai junto, e ele aciona o plantão dele pelo próprio e-mail, SMS, chamadas e push deste servidor. Por isso, um projeto neste servidor nunca recebe uma mensagem sobre o que o impediria de acionar: o e-mail, o SMS, as chamadas, o push, o WhatsApp, o Telegram, o app do Microsoft Teams, os canais de notificação personalizados, o trabalho em segundo plano, o Valkey ou as conexões do PostgreSQL deste servidor.

Um projeto do OneUptime recebe um alerta para cada ocorrência, com a severidade de alerta mais alta do projeto que não esteja arquivada e o rótulo `oneuptime-server`, para que as regras de plantão de alerta do projeto possam acionar quem elas indicam para esse rótulo. Informe o ID de uma política de plantão para acionar essa política também. O alerta é resolvido quando a ocorrência termina. Se alguém o resolver antes disso, o próximo lembrete, no máximo um dia depois, abre um novo. A chave de API de um projeto de outro OneUptime precisa das permissões **Membro do projeto** e **Create Label**, a segunda para criar o rótulo.

Um destino que não aceita uma mensagem não impede nenhum outro de recebê-la. Quando um destino a aceitou, o próprio e-mail dos administradores mestres não a recebe. Uma resolução que um destino não aceita é enviada de novo 5 minutos depois. **Enviar teste**, na linha de um destino, envia a ele um teste, resolvido na hora onde ele abre um incidente ou um alerta, e diz se ele chegou e, se não, o que o receptor respondeu. Também diz quando um alerta teve de ser aberto sem o seu rótulo ou sem a sua política de plantão, porque está arquivada ou não existe mais. Um alerta assim pode não acionar ninguém, por isso o próprio e-mail dos administradores mestres também recebe a mensagem.

Quando você exclui ou desativa algo que está com falha, como uma sonda global, a ocorrência também termina: cada destino resolve o que tem aberto sobre ela e diz por quê. Ninguém é informado de que aquilo voltou a funcionar.

#### Os eventos de um webhook

Cada evento é um `POST` de JSON:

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

- `event` é `opened`, `reminder` (uma vez por dia enquanto a ocorrência durar), `cleared` ou `test`.
- `findingKey` nomeia a ocorrência: uma descoberta da Integridade do OneUptime, ou `outage:` e o que parou, como `outage:email`.
- `level` é `fix` ou `warn`. `fix` diz o que fazer, e fica vazio quando `words` já o diz.
- `adminUrl` abre a página onde a ocorrência é corrigida, ou a Integridade do OneUptime. `guideUrl` abre o guia dela, ou é `null`.
- O cabeçalho `X-OneUptime-Event` também nomeia o evento, como `server-alert.opened`.
- O cabeçalho `X-OneUptime-Signature` é `sha256=` e o HMAC-SHA256 do corpo, em hexadecimal, com o segredo compartilhado como chave. Confira-o com o corpo tal como chegou antes de agir sobre o evento:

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

Responda com um 2xx assim que tiver o evento. Um receptor que responde 429 ou um 5xx recebe o evento de novo, no máximo duas vezes, depois de 1 segundo e depois de 2, ou depois do `Retry-After` dele, quando ele informa um, até 5 segundos.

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
