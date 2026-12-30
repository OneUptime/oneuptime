# Provedores de SMS e chamadas

O OneUptime oferece suporte a 13 provedores nativos de SMS e chamadas de voz entre plataformas CPaaS em nuvem pública, provedores de nuvem de grande porte e infraestrutura local em rede isolada. Você pode configurar um provedor diferente para SMS e para chamadas de voz tanto no nível global do servidor quanto por projeto.

:::cards
- [Provedores compatíveis](#provedores-compatíveis): Compare canais, DTMF interativo, políticas de chamadas recebidas e suporte a redes isoladas.
- [Roteamento combinado](#roteamento-combinado): Combine qualquer provedor de SMS com qualquer provedor de voz globalmente ou por projeto.
- [Configurar no painel](#configurar-no-painel): Defina padrões do servidor ou credenciais de provedor por projeto.
- [Substituições por ambiente e Helm](#substituições-por-ambiente-e-helm): Gerencie o roteamento de provedores como código com Docker Compose ou Helm.
- [SMS e chamadas em rede isolada](/docs/self-hosted/air-gapped-sms-and-calls): Execute alertas sem acesso à internet usando SMPP, SNPP, modems celulares ou SIP.
:::

## Roteamento combinado

A entrega de SMS e a entrega de chamadas de voz são resolvidas de forma independente em cada alerta, acionamento de plantão, verificação por telefone e notificação de página de status. Por exemplo, uma implantação pode enviar SMS por um SMSC SMPP interno ou pelo Amazon SNS enquanto realiza chamadas de voz interativas via Telnyx, AWS End User Messaging ou o SIP Voice Gateway offline.

```mermaid title="Roteamento independente de provedores de SMS e voz"
flowchart TB
    Alert["Notificação do OneUptime"]
    SmsPath["Canal de SMS"]
    CallPath["Canal de chamada de voz"]
    SmsProv["Provedor de SMS<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Provedor de voz<br/>Twilio, Telnyx e<br/>SIP Gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Ordem de resolução para cada canal:

1. Substituição de projeto configurada em **Configurações do projeto > Notificações > Canais de notificação** correspondente ao canal (**Chamadas e SMS**, **Somente SMS** ou **Somente chamadas**).
2. Substituição global por variável de ambiente (`GLOBAL_SMS_PROVIDER` ou `GLOBAL_CALL_PROVIDER`).
3. Configuração global do servidor salva em **Admin Dashboard > Configurações > Chamadas e SMS**.

## Provedores compatíveis

| Provedor | SMS | Chamadas de voz | DTMF interativo | Chamadas recebidas | Pronto para rede isolada |
| --- | --- | --- | --- | --- | --- |
| Twilio | Sim | Sim | Sim | Sim | Não |
| AWS End User Messaging | Sim | Sim | Não | Não | GovCloud / VPC |
| Amazon SNS | Sim | Não | Não | Não | GovCloud / VPC |
| Telnyx | Sim | Sim | Sim | Sim | Não |
| Vonage | Sim | Sim | Sim | Sim | Não |
| Plivo | Sim | Sim | Sim | Sim | Não |
| Azure Communication Services | Sim | Sim | Sim | Não | Azure Gov |
| Sinch | Sim | Sim | Sim | Não | Regional UE/EUA/AU/BR/CA |
| Modelo HTTP (SMSEagle / Teltonika / Personalizado) | Sim | Sim | Personalizado | Não | Sim |
| SMPP v3.4 nativo | Sim | Não | Não | Não | Sim |
| SNPP nativo (RFC 1861) | Sim | Não | Não | Não | Sim |
| SIP Voice Gateway | Não | Sim | Sim | Sim | Sim |
| Gateway personalizado de SMS e chamadas | Sim | Sim | Por URLs de ação | Não | Sim |

## Configurar no painel

:::steps
### Abra as configurações globais
No Admin Dashboard, abra **Configurações > Chamadas e SMS**.

### Escolha o provedor de SMS
Selecione o cartão **Provedor de SMS**, escolha o seu provedor, informe os detalhes de conexão e as credenciais e clique em **Salvar**. Os campos secretos são criptografados em repouso e nunca são retornados nas respostas da API.

### Escolha o provedor de chamadas de voz
Selecione o cartão **Provedor de chamadas**, escolha o mesmo provedor ou um provedor de voz diferente, informe as credenciais e clique em **Salvar**.

### Teste a entrega
Use **Enviar SMS de teste** e **Fazer chamada de teste** na página para confirmar a entrega de ponta a ponta antes de direcionar agendamentos de plantão de produção.
:::

### Substituições por projeto

Os projetos podem usar suas próprias credenciais de provedor de SMS ou de voz sem afetar outros projetos no mesmo servidor. Abra **Configurações do projeto > Notificações > Canais de notificação**, adicione uma configuração de provedor e defina **Usar para** como **Somente SMS**, **Somente chamadas** ou **Chamadas e SMS**. Uma credencial salva só é enviada para o endereço para o qual foi informada: alterar o endereço faz com que ela seja pedida novamente.

## Substituições por ambiente e Helm

Para implantações com GitOps, Terraform ou Kubernetes que armazenam credenciais em Secrets em vez de no PostgreSQL, defina `GLOBAL_SMS_PROVIDER` e `GLOBAL_CALL_PROVIDER` de forma independente. Enquanto uma delas estiver definida, o Admin Dashboard mostra o provedor que ela indica e o que houver de errado nas configurações dele. Ele não é alterado ali: altere a variável e reinicie o OneUptime.

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

Valores válidos de `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` e `sinch`.

Valores válidos de `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` e `sip-voice-gateway`.

> [!NOTE]
> No chart do Helm, os valores inline `smsProvider.secretsJson` e `callProvider.secretsJson` são armazenados no Secret `<release>-integrations` e injetados via `secretKeyRef`, em vez de variáveis de ambiente simples no pod. Para clusters de produção, forneça um Secret gerenciado externamente com `existingSecret.name`.

### Autenticação com OAuth 2.0 e troca de tokens para os modelos HTTP

Para gateways REST de SMS e voz soberanos ou regulamentados que exigem tokens de curta duração (como os tokens `client_credentials` do OAuth 2.0 no **Keycloak** ou os tokens de login do **Wazo `wazo-auth`**), configure `tokenAuthMode` (`oauth2-client-credentials` ou `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` e `tokenHeaderName` em **Avançado**, no provedor **Modelo HTTP**. Veja [SMS e chamadas em rede isolada](/docs/self-hosted/air-gapped-sms-and-calls#autenticação-com-oauth2-e-troca-de-tokens-modelo-http) para exemplos JSON completos.

## Callbacks de entrega

Provedores em nuvem e locais relatam o status de entrega assíncrono e as teclas pressionadas no teclado interativo de volta ao OneUptime por meio de endpoints de webhook assinados:

| Provedor | Caminho de callback de SMS | Caminho de callback de voz |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Configurado via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Não aplicável | `/notification/call/sip-status-callback/<id>/<token>` |

Para **AWS End User Messaging / SNS** e **Azure Communication Services**, o OneUptime gera automaticamente o segredo do relatório de entrega (`<token>`) quando você salva o provedor (ou você pode definir um **Segredo do relatório de entrega** próprio em **Avançado**). Abra as configurações do provedor salvo para copiar a URL de callback completa, ou passe `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) em `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

O Admin Dashboard lê esses relatórios do provedor do próprio servidor. Quando cinco SMS em uma hora, para três ou mais números, não são entregues embora o provedor os tenha aceitado, ele diz que o SMS está falhando, até que um SMS do mesmo número seja entregue. As chamadas que não puderam ser conectadas contam da mesma forma. No Twilio, o código de erro também conta: consulte [Teste a entrega e os callbacks separadamente](/docs/self-hosted/twilio-integration#4-teste-a-entrega-e-os-callbacks-separadamente).

## Próximos passos

:::cards
- [SMS e chamadas em rede isolada](/docs/self-hosted/air-gapped-sms-and-calls): Implante SMS, pagers e chamadas de voz SIP locais sem acesso à internet.
- [Integração do Twilio](/docs/self-hosted/twilio-integration): Configure contas do Twilio, vozes e números de telefone.
- [Gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway): Conecte um gateway de webhook JSON personalizado.
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): Monitore a latência de entrega e as taxas de sucesso por provedor.
:::
