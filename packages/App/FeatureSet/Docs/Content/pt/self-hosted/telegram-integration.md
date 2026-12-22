# Integração com Telegram

Conecte um bot do [Telegram](https://telegram.org) ao seu servidor OneUptime auto-hospedado para que a equipe de plantão receba alertas, incidentes e atualizações de status diretamente no Telegram. A configuração leva cerca de um minuto com o [@BotFather](https://t.me/BotFather) e funciona imediatamente atrás de uma VPN ou firewall, sem porta de entrada e sem comandos `curl`.

:::cards
- [Conecte seu bot](#conecte-seu-bot): Crie um bot com o `@BotFather` e conecte-o em uma única etapa.
- [Envie uma mensagem de teste](#envie-uma-mensagem-de-teste): Confirme que o seu bot consegue entregar mensagens em um chat do Telegram.
- [Ative o Telegram nos projetos](#ative-o-telegram-nos-projetos): Ative o Telegram por projeto e vincule as contas da equipe.
- [Polling vs. webhook](#polling-vs-webhook): Como o OneUptime recebe mensagens de verificação `/start`.
- [Solução de problemas](#solução-de-problemas): Erros comuns do Telegram e como resolvê-los.
:::

## Como funciona

```mermaid title="Vinculação e alertas pelo seu bot do Telegram"
flowchart TB
    responder["Plantonista envia<br/>código /start"] --> telegram["API de Bots do Telegram"]
    telegram -->|"Polling ou webhook"| oneuptime["OneUptime"]
    oneuptime -->|"HTTPS de saída"| alert["Alerta no chat<br/>do plantonista"]
```

O envio de alertas usa sempre HTTPS de saída do OneUptime para `api.telegram.org`. Para vincular uma conta pessoal do Telegram, cada plantonista envia `/start <code>` ao seu bot para que o OneUptime capture o ID do chat. Por padrão, o OneUptime consulta o Telegram por essas mensagens via HTTPS de saída (**Poll Telegram for Messages**), dispensando qualquer acesso de entrada pela internet.

## Conecte seu bot

:::steps
### Crie um bot no Telegram

Abra o Telegram, converse com o [@BotFather](https://t.me/BotFather) e envie `/newbot`. Siga as instruções para escolher um nome de exibição e um nome de usuário terminado em `bot` (por exemplo, `OneUptimeAlertsBot`). Copie o token do bot retornado pelo BotFather, como `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Cole o token no OneUptime

No Painel de administração, vá para **Configurações → Telegram**, cole o token em **Bot Token** e clique em **Connect Bot**.

O OneUptime verifica o token com o Telegram, preenche o nome de usuário do bot automaticamente e ativa **Poll Telegram for Messages**.
:::

Se o servidor não puder acessar `api.telegram.org` ao salvar as configurações, clique em **Enter bot username manually** abaixo do campo do token para salvar **Bot Token** e **Bot Username** diretamente.

## Envie uma mensagem de teste

:::steps
### Inicie um chat com o seu bot

Abra o seu bot no Telegram (clique no link `@username` no topo do cartão **Telegram Bot**) e envie `/start`. O Telegram só permite que um bot envie mensagens a uma pessoa depois que ela iniciar uma conversa com ele.

### Descubra seu ID de chat

Envie qualquer mensagem para o [@userinfobot](https://t.me/userinfobot) no Telegram para ver seu ID numérico de chat.

### Envie o teste

Digite esse ID de chat em **Send Test Message** e clique em **Send Test Message**. Confirme se a notificação de teste chega no Telegram.
:::

## Ative o Telegram nos projetos

:::steps
### Ative o Telegram em cada projeto

O Telegram começa desativado em todos os novos projetos. Um Proprietário do projeto, um **Administrador de cobrança** ou alguém com **Manage Billing** ativa **Telegram** em **Configurações do projeto → Notificações → Canais de notificação**. Um Administrador do projeto não pode alterar essa chave.

### Plantonistas vinculam suas contas

Os membros da equipe abrem **Configurações do usuário → Métodos de notificação → Telegram** e clicam em **Add Telegram Account**. A janela **Verify Telegram Account** abre na hora para que escaneiem o QR code, cliquem em **Open in Telegram** ou copiem o comando `/start` para o Telegram, e depois cliquem em **I've sent the message — check**.

### Escolha eventos e regras de plantão

Verificar a conta adiciona imediatamente as regras padrão de plantão. Os plantonistas podem escolher quais atualizações chegam no Telegram em **Configurações do usuário → Configurações de notificação** e ajustar a ordem de acionamento em **Configurações do usuário → Como me contatar**.
:::

## Polling vs. webhook

Os usuários vinculam a conta do Telegram enviando `/start <code>` ao seu bot. O OneUptime pode receber essas mensagens de duas maneiras:

| Modo | Ideal para | Acesso de entrada necessário |
| --- | --- | --- |
| **Poll Telegram for Messages** (padrão) | Quase todas as instalações, inclusive atrás de VPN ou firewall | Nenhum (apenas HTTPS de saída) |
| **Webhook** (opcional) | Instalações HTTPS públicas que preferem entrega push do Telegram | `POST /api/notification/telegram/webhook` via HTTPS |

### Polling (recomendado)

**Connect Bot** ativa **Poll Telegram for Messages** automaticamente. O OneUptime busca novas mensagens `/start` no Telegram a cada poucos segundos via HTTPS de saída, sem segredo de webhook e sem regra de entrada no firewall. Se o bot tinha um webhook anterior, o OneUptime o remove automaticamente porque o Telegram entrega atualizações para webhook ou para `getUpdates`, nunca ambos.

### Webhook (opcional)

Se o seu servidor for acessível via HTTPS público e você preferir que o Telegram envie mensagens `/start` diretamente ao OneUptime:

:::steps
### Abra More settings

Em **Admin Dashboard → Configurações → Telegram**, expanda **More settings** no final da página.

### Desative o polling

Desative **Poll Telegram for Messages**.

### Registre o webhook em um clique

Clique em **Register Webhook**. O OneUptime gera um token secreto forte de 43 caracteres, salva-o e chama automaticamente a API `setWebhook` do Telegram para `POST /api/notification/telegram/webhook`.
:::

Na mesma seção você pode clicar em **Check Status** para ver a URL registrada no Telegram, atualizações pendentes e o último erro de entrega, clicar em **Rotate Secret** para gerar um novo segredo `X-Telegram-Bot-Api-Secret-Token` e atualizar o Telegram, ou expandir **Show manual curl command** se registrar o webhook por meio de uma URL de proxy reverso personalizada.

O Telegram envia requisições de webhook a partir de `149.154.160.0/20` e `91.108.4.0/22`, permitindo restringir o acesso de entrada no firewall a essas faixas. Veja [Atrás de uma VPN ou firewall](/docs/self-hosted/behind-a-firewall#telegram).

## Solução de problemas

:::details "Forbidden: bot can't initiate conversation with a user"
O Telegram impede que bots enviem mensagens a um usuário até que ele inicie um chat com o bot. Abra seu bot no Telegram, envie `/start` e tente **Send Test Message** novamente.
:::

:::details "Telegram did not accept this bot token" ou "Unauthorized"
Verifique se você copiou o token completo do `@BotFather` (`digits:characters`), sem espaços ou texto extra. Se o token foi revogado no `@BotFather`, clique em **Edit Bot** e salve o token atual.
:::

:::details Membros da equipe não conseguem adicionar uma conta do Telegram em um projeto
O Telegram começa desativado em todos os projetos. Peça a um Proprietário do projeto, um **Administrador de cobrança** ou alguém com **Manage Billing** para ativar **Telegram** em **Configurações do projeto → Notificações → Canais de notificação**.
:::

:::details A verificação da conta permanece em "Still waiting"
Expanda **More settings** em **Admin Dashboard → Configurações → Telegram**. Se **Poll Telegram for Messages** estiver ativado, verifique se o servidor consegue acessar `api.telegram.org` via HTTPS. Se estiver usando webhook, clique em **Check Status** para confirmar se o Telegram alcança seu endpoint HTTPS sem erros de certificado ou firewall.
:::

:::details "Telegram webhooks require an HTTPS URL"
O Telegram só entrega webhooks para endpoints HTTPS públicos com certificado TLS confiável. Mantenha **Poll Telegram for Messages** ativado se o seu servidor OneUptime rodar em HTTP simples ou em uma rede privada.
:::

## Próximos passos

:::cards
- [Métodos de notificação](/docs/notifications/notification-methods): Como os plantonistas vinculam e verificam suas contas do Telegram.
- [Atrás de uma VPN ou firewall](/docs/self-hosted/behind-a-firewall#telegram): Mantenha o OneUptime fora da internet pública usando alertas do Telegram.
- [Etapa de workflow do Telegram](/docs/integrations/telegram): Publique atualizações de alertas e incidentes em um grupo ou canal do Telegram a partir de um workflow.
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): Meça as taxas de entrega e falhas do Telegram.
:::
