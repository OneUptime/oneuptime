# Integração com WhatsApp

Conecte sua conta da [Meta WhatsApp Business Platform](https://business.facebook.com/) ao seu servidor OneUptime auto-hospedado para que plantonistas recebam alertas, incidentes e códigos de verificação pelo WhatsApp. O envio exige apenas duas credenciais — um **Access Token** permanente e o **Phone Number ID** numérico — e funciona por HTTPS de saída sem porta de entrada.

:::cards
- [Conectar o Meta WhatsApp](#conectar-o-meta-whatsapp): Crie um token de System User e valide as credenciais em uma etapa.
- [Aprovar modelos de mensagem](#aprovar-modelos-de-mensagem): Comece pelos dois modelos essenciais e verifique o status de aprovação ao vivo.
- [Enviar uma mensagem de teste](#enviar-uma-mensagem-de-teste): Confirme a entrega com `oneuptime_test_notification`.
- [Ativar o WhatsApp para projetos](#ativar-o-whatsapp-para-projetos): Ative o WhatsApp por projeto para que membros verifiquem seus números.
- [Webhooks de status de entrega (opcional)](#webhooks-de-status-de-entrega-opcional): Acompanhe confirmações Delivered, Read e Failed da Meta.
- [Solução de problemas](#solução-de-problemas): Erros comuns do Meta WhatsApp e como resolvê-los.
:::

## Como funciona

```mermaid title="Envio de alertas e atualizações opcionais de entrega via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"HTTPS de saída<br/>(mensagem de modelo)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp do plantonista"]
    meta -.->|"Webhook assinado opcional<br/>(Delivered / Read / Failed)"| oneuptime
```

Todo alerta e código de verificação de saída é enviado por HTTPS de saída do OneUptime para `graph.facebook.com`. A Meta exige um modelo aprovado para qualquer mensagem do WhatsApp iniciada pela empresa. Webhooks de status de entrega são opcionais: sem eles os alertas funcionam normalmente; adicionando-os, o OneUptime registra `Delivered`, `Read` e `Failed` nos logs do WhatsApp e nas linhas do tempo de plantão.

## Conectar o Meta WhatsApp

:::steps
### Criar um token de System User no Meta Business Manager

Entre no [Meta Business Manager](https://business.facebook.com/), abra **Business Settings → Accounts → WhatsApp Accounts** e selecione a conta dona do seu número remetente aprovado. Em **Business Settings → Users → System Users**, crie um usuário do sistema **Admin**, atribua-o a essa conta WhatsApp Business e gere um token permanente com as permissões `whatsapp_business_messaging` e `whatsapp_business_management`.

### Copiar seu Access Token e Phone Number ID

Copie o **Access Token** permanente e o **Phone Number ID** numérico do seu número remetente no Meta WhatsApp Manager. Certifique-se de copiar o **Phone Number ID** numérico, e não o número de telefone formatado.

### Conectar no Painel Administrativo

No Painel Administrativo, abra **Configurações → WhatsApp**, cole **Access Token** e **Phone Number ID** e clique em **Connect WhatsApp**.

O OneUptime valida ambas as credenciais ao vivo na Meta Graph API antes de salvá-las. Se o servidor não puder acessar `graph.facebook.com` ao salvar, clique em **Save credentials without verifying** abaixo de **Connect WhatsApp**.
:::

## Aprovar modelos de mensagem

A Meta bloqueia qualquer mensagem de modelo do WhatsApp até que um modelo com o nome exato, idioma (`en`) e variáveis correspondentes seja aprovado no [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Comece por estes dois modelos essenciais:

| Nome do modelo | Categoria | Usado para |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** em **Painel Administrativo → Configurações → WhatsApp** |
| `oneuptime_verification_code` | Authentication | Códigos de verificação de 6 dígitos ao adicionar um número WhatsApp |

Em **Painel Administrativo → Configurações → WhatsApp**, os dois modelos essenciais aparecem no cartão **Message Templates** com botões de cópia rápida para nome e corpo. Clique em **Browse All Templates** para pesquisar e copiar todos os modelos de plantão e proprietário.

### Verificar status de aprovação ao vivo

Expanda **More settings**, clique em **Edit Meta IDs** e salve seu **Business Account ID** numérico (WABA ID) de **Business Settings → Business Info** (ou **Business Settings → WhatsApp Accounts → Settings**). Depois clique em **Check Approval Status** em **Message Templates** para consultar Approved, Pending, Missing e Rejected direto da Meta Graph API.

## Enviar uma mensagem de teste

:::steps
### Confirmar que o modelo de teste está aprovado

Verifique se `oneuptime_test_notification` está aprovado no Meta WhatsApp Manager.

### Enviar o teste

Em **Send Test Message**, informe um número destinatário no formato internacional E.164 completo (por exemplo, `+11234567890`) e clique em **Send Test Message**. Confirme o recebimento no WhatsApp.
:::

## Ativar o WhatsApp para projetos

:::steps
### Ativar o WhatsApp em cada projeto

O WhatsApp começa desativado em todo novo projeto. Um Proprietário do projeto, um **Billing Admin** ou alguém com **Manage Billing** ativa **WhatsApp** em **Configurações do projeto → Notificações → Canais de notificação**. Um Administrador do projeto não pode alterar essa opção.

### Plantonistas adicionam e verificam seus números

Membros da equipe abrem **Configurações do usuário → Métodos de notificação → WhatsApp**, clicam em **Add WhatsApp Number** e inserem o código de 6 dígitos enviado por `oneuptime_verification_code`.

### Escolher eventos e regras de plantão

A verificação adiciona regras de plantão padrão imediatamente. Plantonistas escolhem quais atualizações chegam por WhatsApp em **Configurações do usuário → Configurações de notificação** e ajustam a sequência em **Configurações do usuário → Como me contatar**.
:::

## Webhooks de status de entrega (opcional)

Alertas e códigos de verificação funcionam sem webhooks. Se seu servidor for acessível por HTTPS público e você quiser que a Meta envie atualizações `Delivered`, `Read` e `Failed` ao OneUptime:

:::steps
### Gerar um Verify Token e salvar o App Secret

Em **Painel Administrativo → Configurações → WhatsApp**, expanda **More settings** no final da página. Clique em **Generate Verify Token** para que o OneUptime gere e salve um **Webhook Verify Token** forte. Depois abra [Meta for Developers](https://developers.facebook.com/apps/), copie o **App Secret** em **Settings → Basic** e salve via **Edit Webhook Settings**.

### Inscrever-se no Meta for Developers

No seu app Meta, abra **WhatsApp → Configuration → Webhooks** e clique em **Configure**. Cole **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) e seu **Webhook Verify Token**, envie para validar e inscreva-se no campo `messages`.
:::

O OneUptime verifica o cabeçalho `X-Hub-Signature-256` em toda requisição recebida `POST /api/notification/whatsapp/webhook` usando seu **App Secret** e recusa requisições sem assinatura ou inválidas. Veja [Atrás de uma VPN ou firewall](/docs/self-hosted/behind-a-firewall#whatsapp) para notas de firewall.

## Solução de problemas

:::details "Meta rejected this access token" ou erros de token expirado
Tokens temporários da página API Setup da Meta expiram em 24 horas. Gere um token permanente para um System User **Admin** no Meta Business Manager com as permissões `whatsapp_business_messaging` e `whatsapp_business_management`, e clique em **Edit Credentials** para atualizar.
:::

:::details "Template name does not exist in the translation" ao testar
Crie `oneuptime_test_notification` (idioma `en`) no Meta WhatsApp Manager e aguarde a aprovação da Meta. Salve seu **Business Account ID** e clique em **Check Approval Status** para confirmar que a Meta o marca como **Approved**.
:::

:::details Membros da equipe não conseguem adicionar um número WhatsApp no projeto
O WhatsApp começa desativado em cada projeto. Peça a um Proprietário do projeto, **Billing Admin** ou alguém com **Manage Billing** para ativar **WhatsApp** em **Configurações do projeto → Notificações → Canais de notificação**.
:::

:::details O status de entrega permanece em "Sent" em vez de "Delivered" ou "Read"
Expanda **More settings** em **Painel Administrativo → Configurações → WhatsApp** e confirme que **Webhook Verify Token** e **App Secret** estão definidos, que o servidor responde em HTTPS público em `/api/notification/whatsapp/webhook` e que o app Meta está inscrito no campo de webhook `messages`.
:::

## Próximos passos

:::cards
- [Métodos de notificação](/docs/notifications/notification-methods): Como plantonistas adicionam e verificam números WhatsApp.
- [Atrás de uma VPN ou firewall](/docs/self-hosted/behind-a-firewall#whatsapp): Mantenha o OneUptime fora da internet pública enviando alertas pelo WhatsApp.
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): Meça taxas de entrega e falhas do WhatsApp.
- [Integração com Telegram](/docs/self-hosted/telegram-integration): Conecte um bot do Telegram junto com o WhatsApp.
:::
