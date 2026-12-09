# Telegram

Envie uma mensagem para um chat, grupo ou canal do [Telegram](https://telegram.org) quando um alerta dispara ou um incidente é aberto. A etapa de workflow **Enviar mensagem ao Telegram** do OneUptime a envia como um bot que você cria, e um modelo pronto monta o workflow para alertas. Esta integração é de **saída**: o bot envia mensagens e não lê o que é dito no chat.

:::cards
- [Como funciona](#como-funciona): O que o workflow faz quando um alerta dispara.
- [Configuração](#configurar-a-integração): Um bot, o chat dele e depois o workflow: pelo modelo ou do zero.
- [Dicas](#dicas): Texto simples, mensagens longas e incidentes.
- [Solução de problemas](#solução-de-problemas): O que os erros do Telegram significam e o que mudar.
:::

## Como funciona

```mermaid title="De um alerta a uma mensagem do Telegram"
flowchart TB
    fired["Alerta disparado"] --> trigger["Ao criar: Alerta"]
    trigger --> step["Enviar mensagem<br/>ao Telegram"]
    step -->|"Sucesso"| chat["Mensagem no<br/>seu chat"]
    step -->|"Erro"| failed["A execução falha<br/>e diz por quê"]
```

A etapa envia o **Texto da mensagem** para o chat, como o seu bot, pela Bot API do Telegram. Ela segue pela saída **Sucesso** quando o Telegram aceita a mensagem, e pela saída **Erro**, com o motivo do Telegram, quando o Telegram a recusa. Sem nada ligado a **Erro**, como no modelo, uma execução que não conseguiu enviar falha, e as suas **Etapas** dizem por quê.

## Antes de começar

- Uma conta do Telegram, para criar o bot e adicioná-lo ao chat.
- No OneUptime, o direito de criar workflows e variáveis. No OneUptime Cloud, os workflows precisam do plano **Growth** ou superior.

## Configurar a integração

:::steps
### Criar um bot

No Telegram, envie `/newbot` para [@BotFather](https://t.me/BotFather) e responda às perguntas dele. Ele dá a você o token do bot, por exemplo `123456789:ABCdefGhIJKlmnoPQRstuVWxyz`. Quem tiver o token pode enviar mensagens como o seu bot, então guarde-o com o mesmo cuidado que uma senha.

### Encontrar o ID do chat

1. Adicione o bot ao grupo, ou torne-o administrador do canal. Para escrever para uma pessoa, ela primeiro inicia um chat com o bot.
2. Envie no grupo uma mensagem que mencione o bot, por exemplo `/start@your_bot`, para que o bot a veja.
3. Abra `https://api.telegram.org/bot<token>/getUpdates` em um navegador, com o token do bot no lugar de `<token>`.
4. Procure `"chat":{"id":` na resposta. O número que vem depois é o ID do chat. O ID de um grupo começa com `-`, e o de um grupo grande com `-100`.

Um canal público pode ser indicado pelo seu `@username` em vez de um ID.

### Criar o workflow

Comece pelo modelo, que monta o workflow inteiro para alertas, ou do zero.

:::tabs
@tab Pelo modelo
1. Abra **Fluxos de trabalho** e clique em **Criar fluxo de trabalho**.
2. Digite `Telegram` em **Pesquisar modelos…**, clique em **Tell Telegram when an alert fires** e depois em **Usar este modelo**.
3. Mantenha o nome **Notify Telegram on new alert** ou mude-o, e clique em **Próximo**.
4. Cole o token em **Token do bot do Telegram** e o ID em **Telegram Chat ID**, e clique em **Criar fluxo de trabalho**.

O workflow abre no **Construtor** com duas etapas: **Ao criar: Alerta** e **Enviar mensagem ao Telegram**, que envia o número, o título, a gravidade e o estado do alerta. O token é salvo como a variável secreta `telegramBotToken` do workflow, e o ID como `telegramChatId`.
@tab Do zero
1. Salve o token como uma variável global secreta: vá em **Fluxos de trabalho → Variáveis globais**, clique em **Criar: Variável do fluxo de trabalho**, dê o nome `TELEGRAM_BOT_TOKEN` e clique em **Próximo**. Cole o token em **Conteúdo**, ative **Segredo** e clique em **Criar: Variável do fluxo de trabalho**.
2. Vá em **Fluxos de trabalho**, clique em **Criar fluxo de trabalho**, escolha **Começar do zero**, dê um nome ao workflow e clique em **Criar fluxo de trabalho**.
3. No **Construtor**, clique em **Escolha o que inicia este fluxo de trabalho** e escolha **Ao criar: Alerta** em **Populares**. Clique no gatilho: os seus **Campos a repassar** começam com **Título**, então clique em **Adicionar campo** e escolha os outros campos que a sua mensagem mostra, por exemplo **Alert Number With Prefix**.
4. Clique em **Adicionar componente**, pesquise `telegram` e clique em **Enviar mensagem ao Telegram**. Conecte a saída **Sucesso** do gatilho a ela.
5. Clique na nova etapa. Em **Token do bot do Telegram**, clique em **{ }** e escolha `TELEGRAM_BOT_TOKEN` em **Global variables**. Informe o ID do chat em **ID do chat**, escreva a mensagem em **Texto da mensagem** e insira os campos do alerta com **{ }**.
:::

Uma mensagem feita do zero lê os campos do alerta com referências como estas:

```text
🚨 Alert {{local.components.alert-on-create-1.returnValues.model.alertNumberWithPrefix}} fired
Title: {{local.components.alert-on-create-1.returnValues.model.title}}
```

### Ativar e testar

Ative o interruptor **Habilitado** no topo do **Construtor**. A partir daí, cada novo alerta é enviado para o chat.

Para testar sem disparar um alerta, clique em **Executar fluxo de trabalho** e escolha um alerta que você já tem em **Alerta**: os mais recentes são listados, e digitar o número dele ou parte do título encontra outro. Clique em **Executar fluxo de trabalho manualmente** e confirme com **Executar**. O painel **Execução do Fluxo de Trabalho** acompanha a execução, e a mensagem aparece no chat. Se a etapa seguir por **Erro**, a execução falha, e a entrada da etapa em **Etapas** diz por quê: veja [Solução de problemas](#solução-de-problemas).
:::

## Dicas

- **Texto simples.** A etapa envia o texto como foi digitado, sem a formatação do Telegram, então `*` e `_` aparecem como estão.
- **Respeitar o limite de 4.096 caracteres.** O Telegram aceita mensagens de até 4.096 caracteres. Uma mais longa é cortada, e termina com "… (truncated — see OneUptime for the full text)", em vez de ser recusada.
- **Incidentes também.** Monte o mesmo workflow sobre **Ao criar: Incidente**, ou sobre **Ao atualizar: Incidente** para mudanças de estado. Para enviar só alguns alertas, coloque um bloco **Se / Senão** antes da etapa.
- **O formato do token é verificado.** Um token que não tem o formato `123456789:ABCdef…` interrompe a execução antes de qualquer envio, e o token nunca é gravado no log.

## Solução de problemas

Quando a etapa segue por **Erro**, a execução falha, e a entrada da etapa nas **Etapas** da execução traz o motivo do Telegram. O bot precisa estar no chat, então verifique isso primeiro.

:::details O Telegram responde "Bad Request: chat not found"
O **ID do chat** está errado, ou o bot não consegue ver o chat: adicione o bot ao grupo, torne-o administrador do canal, ou peça à pessoa que inicie um chat com o bot. O ID de um grupo começa com `-`.
:::

:::details O Telegram responde "Forbidden: bot was blocked by the user" ou "bot is not a member"
A pessoa bloqueou o bot, ou o bot foi removido do grupo ou do canal. Adicione-o de novo, ou envie para outro chat.
:::

:::details O Telegram responde "Unauthorized"
O Telegram não aceitou o token: ele foi revogado no @BotFather, ou copiado errado. Copie o token atual do bot no @BotFather e substitua o valor da variável.
:::

:::details O Telegram responde "Too Many Requests: retry after"
O Telegram limita a velocidade com que um bot envia, principalmente para um grupo. Uma rajada de alertas pode atingir esse limite: envie menos mensagens, por exemplo só para algumas gravidades.
:::

## Próximos passos

:::cards
- [Integração com Telegram](/docs/self-hosted/telegram-integration): Conecte um bot do Telegram em um servidor auto-hospedado para alertas pessoais de plantão.
- [Componentes de workflow](/docs/workflows/components#telegram): Cada configuração da etapa e o que as saídas dela significam.
- [Discord](/docs/integrations/discord): A mesma ideia, em um canal do Discord.
- [Execuções de workflow](/docs/workflows/runs-and-logs): Leia o que cada execução do workflow fez.
- [Visão geral das integrações](/docs/integrations/index): O padrão de saída e as outras ferramentas que você pode conectar.
:::
