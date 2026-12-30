# Visão geral dos alertas

Um alerta avisa sua equipe sobre um problema que deve ser examinado antes que seus usuários percebam: um disco enchendo, um certificado prestes a expirar, uma taxa de erros subindo aos poucos. Ele pode acionar quem está de plantão e notificar seus proprietários, mas nunca aparece em uma página de status e nunca avisa seus assinantes. Esta página explica de onde vêm os alertas, onde eles ficam no painel e como sua equipe trabalha com eles. Não sabe se um problema é um alerta ou um incidente? [Qual devo usar?](/docs/introduction/which-one#incidente-alerta-ou-outro-tipo-de-problema) coloca os dois lado a lado.

:::cards
- [Alertas e incidentes](#alertas-e-incidentes): O que um problema deve ser e como os dois se relacionam.
- [De onde vêm os alertas](#de-onde-vêm-os-alertas): Monitores, SLOs, chat, Pergunte à IA, a API ou manualmente.
- [Criar um alerta manualmente](#criar-um-alerta-manualmente): Duas etapas no painel.
- [Responder a um alerta](#responder-a-um-alerta): Confirme, resolva ou declare um incidente.
:::

## Como funciona

A maioria dos alertas é gerada por um monitor cujos critérios correspondem. Alguns vêm de um SLO consumindo seu orçamento de erros, de uma regra de segurança, de um acionamento enviado pelo Slack ou pelo Microsoft Teams, do Pergunte à IA, ou de uma pessoa. Seja qual for a origem, um alerta é sempre o mesmo registro, e as mesmas regras são executadas nele.

```mermaid title="De um sinal às pessoas que cuidam dele"
flowchart TB
    sources["Monitores, SLOs, chat,<br/>a API ou uma pessoa"] --> alert["Novo alerta"]
    alert --> rules["As regras de alerta<br/>são executadas"]
    rules --> people["Plantão acionado,<br/>proprietários notificados"]
    rules --> episode["Agrupado em<br/>um episódio"]
```

- **As regras dão forma a ele.** As regras de privacidade, de proprietário, de rótulos e de plantão são executadas no momento em que um alerta é criado, e as regras de runbook iniciam os procedimentos correspondentes. Veja [Regras e configurações de alertas](/docs/alerts/settings).
- **As políticas de plantão acionam as pessoas.** As políticas que o alerta indica, mais as que suas regras de plantão adicionam, acionam suas pessoas até que alguém confirme o alerta.
- **Os episódios agrupam o ruído.** Uma regra de agrupamento reúne alertas relacionados em um episódio, para que vinte alertas de uma mesma queda sejam uma única coisa a tratar. Veja [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes).

## Alertas e incidentes

Ambos registram um problema, e ambos podem acionar quem está de plantão. O que muda é quem o problema afeta.

|                                  | Alerta                                                 | Incidente                                         |
| -------------------------------- | ------------------------------------------------------ | ------------------------------------------------- |
| **O que é**                      | Um problema que sua equipe deve examinar antes que os usuários sejam afetados | Um problema que afeta seus usuários, como uma queda |
| **Em páginas de status**         | Nunca                                                  | Pode aparecer e avisa os assinantes               |
| **Notas**                        | Notas privadas, só para quem pode ver o alerta                     | Notas públicas para clientes e notas privadas     |
| **Estados iniciais**             | **Identificado**, **Confirmado**, **Resolvido**          | **Identificado**, **Confirmado**, **Resolvido**     |
| **Gravidades iniciais**          | **Alto**, **Baixo**                                      | Critical Incident, Major Incident, Minor Incident |
| **Números em um projeto novo**   | `ALT-42`, e `AE-42` para episódios                     | `INC-42`, e `IE-42` para episódios                |

Gere um alerta quando sua equipe deve olhar antes que alguém de fora perceba, e declare um incidente quando os usuários forem afetados. Se um alerta se revelar parte de uma queda, declare um incidente a partir dele ou vincule-o ao incidente que o explica: veja [Alertas vinculados](/docs/incidents/linked-alerts).

## De onde vêm os alertas

- **Os critérios de um monitor.** Em **Ações** de um critério, ative **Quando os filtros corresponderem, criar um alerta.** e preencha o alerta que ele cria: **Título do alerta** e **Gravidade**, depois, cada um recolhido, **Descrição**, **Propriedade e rótulos**, **Plantão** e **Mais campos**, que contém **Resolver alerta automaticamente**, **Alerta privado** e **Notas de remediação**. Um critério mantém um alerta aberto por vez, um por série em um monitor que agrupa por um campo, e **Resolver alerta automaticamente** o resolve quando o critério deixa de corresponder. Veja [Criar um monitor](/docs/monitor/create-monitor) e [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating).
- **Manualmente.** Clique em **Criar alerta** na lista de alertas, ou na aba **Alertas** de um monitor, host, dispositivo de rede ou outro recurso, que escolhe esse recurso para você. Veja [Criar um alerta manualmente](#criar-um-alerta-manualmente).
- **Pergunte à IA.** No [Pergunte à IA](/docs/ai/ask-ai), peça um alerta: ele o cria como você, vinculado ao recurso de cuja página você perguntou, como a de um host. Para registrar um problema de que alguém já está cuidando, ou que já acabou, peça-o confirmado ou resolvido: ele começa nesse estado e não aciona ninguém. Veja [Criado já confirmado ou resolvido](#criado-já-confirmado-ou-resolvido).
- **A taxa de consumo de um SLO.** Uma regra de taxa de consumo pode criar um alerta quando um SLO gasta seu orçamento de erros rápido demais. Veja [Alertas e incidentes de taxa de consumo](/docs/slo/burn-rate-alerts).
- **Sites de rede e eventos de segurança.** Um site de rede configurado para alertar quando não está saudável abre um alerta quando seu resumo deixa de estar operacional, e suas regras de detecção de eventos de segurança também abrem alertas. Veja [Sites de rede (resumo de saúde e tempo de atividade)](/docs/monitor/network-sites) e [Eventos de segurança (SIEM)](/docs/telemetry/security-events).
- **Um acionamento.** `/oneuptime page` no Slack ou no Microsoft Teams, em qualquer lugar menos no canal próprio de um incidente ou de um alerta, abre um alerta cujo título é a sua mensagem e aciona as pessoas que você indicar. Os blocos de acionamento de um workflow fazem o mesmo com o título e a mensagem que você fornecer. Veja [Acionar alguém pelo Slack](/docs/workspace-connections/slack#acionar-alguém-pelo-slack) e [Paging](/docs/workflows/components#paging).
- **A API, o Terraform e os workflows.** Alertas são um recurso comum: `/api/alert`, o recurso Terraform `oneuptime_alert` e a etapa **Criar: Alerta (um registro)** de um workflow.

## Onde os alertas ficam no painel

Abra **Alertas** no menu **Produtos** da barra superior. A lista de alertas fica em `/dashboard/{projectId}/alerts`, e seu menu lateral reúne tudo sobre alertas:

| Seção                  | O que você faz ali                                                                                                        |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| **Alertas**            | **Todos os alertas** e **Alertas ativos**, cujo selo vermelho conta os alertas que ainda não foram resolvidos.              |
| **Episódios** | **Todos os episódios** e **Episódios ativos**: alertas relacionados, agrupados em um único problema para trabalhar. |
| **IA**                 | **Insights**, **Atividade** e **Configurações**: o que o OneUptime AI aprendeu com seus alertas, tudo o que fez e o que pode fazer. |
| **Espaço de trabalho** | **Slack**, **Microsoft Teams**, **Mattermost** e **Matrix**, conforme o que o projeto conectou, ou **Conectar um espaço de trabalho** quando não tem nenhum. |
| **Regras** | **Todas as regras**, **Regras de agrupamento**, **Regras de plantão**, **Regras de incidentes**, **Regras de proprietário**, **Regras de runbook**, **Regras de privacidade**, **Regras de Rótulos**, **Regras de lembrete**, **Registros de auditoria**. |
| **Configurações** | **Estados e gravidades**, **Modelos e campos**, **Numeração**, **Retenção de dados**. |

**Alertas** e **Episódios** ficam abertas; **IA**, **Espaço de trabalho**, **Regras**, **Configurações** e **Desenvolvedores** começam recolhidas, e uma seção se abre sozinha quando você está em uma de suas páginas. A configuração dos alertas fica aqui, não em **Configurações do projeto**.

A lista mostra **Número do alerta**, **Título**, **Estado**, **Gravidade**, **Confirmado por** (quem confirmou, com o horário ao passar o ponteiro), **Recursos afetados** (infraestrutura ou serviços vinculados, ou o monitor do alerta se nenhum estiver vinculado), **Criado**, **Resolvido** (quando foi resolvido; a coluna fica oculta até você ativá-la em **Colunas**, no menu **⋯** da lista), **Duração**, **Episódio**, **Rótulos** e **Proprietários**. Selecione alertas para agir em vários de uma vez: **Confirmar**, **Resolver**, **Alterar estado**, **Alterar gravidade**, **Atribuir a mim**, **Adicionar proprietário**, **Remover proprietário**, **Adicionar rótulos**, **Remover rótulos**, **Vincular a incidente**, **Declarar incidente** ou excluí-los.

O menu **⋯** no fim da linha de cada alerta faz o mesmo só para esse alerta: **Confirmar** e **Resolver** enquanto o alerta puder dar esse passo, **Alterar estado**, **Alterar gravidade**, **Atribuir a mim** até você ser o proprietário e **Adicionar proprietário** para passá-lo a outra pessoa.

## Criar um alerta manualmente

:::steps
### Abrir o formulário

Vá para **Alertas → Todos os alertas** e clique em **Criar alerta**. O formulário **Criar novo alerta** abre na primeira etapa, **Detalhes do alerta**.

### Descrever o alerta

Preencha o **Título** e escolha uma **Severidade do alerta**; ambos são obrigatórios. Adicione uma **Descrição** se ajudar. Em **Mais campos**, recolhido, você pode escolher um **Estado Inicial**, adicionar **Rótulos** ou ativar **Alerta privado**. **Proprietários** também está lá: você se torna proprietário do alerta que cria de qualquer forma, e cada equipe da qual você é membro está a um clique abaixo do seletor. Um administrador mestre, que gerencia toda a instalação, é a única exceção: ele não se torna proprietário do que cria.

### Escolher o que ele afeta e quem é acionado

Clique em **Próximo** para chegar a **Recursos e plantão**. Escolha o **Monitor** de que se trata e quaisquer **Outros recursos afetados**, como hosts, dispositivos de rede, clusters Kubernetes ou serviços. Em **Política de plantão**, escolha as políticas que serão executadas quando o alerta for criado.

### Criá-lo

Clique em **Próximo** para revisar o resumo e depois em **Criar alerta**. A página do alerta abre e as regras começam a ser executadas. No resumo, a linha **Proprietários** lista cada regra de proprietário que vai adicionar alguém, e quem: veja [Quem será o proprietário](/docs/incidents/declaring-incidents#quem-será-o-proprietário).
:::

Se você deixar **Estado Inicial** vazio, o alerta começa onde todo alerta novo começa: no seu estado de criação, **Identificado** em um projeto novo. Escolher um estado posterior registra um alerta do qual alguém já está cuidando, ou que já terminou; veja [Criado já confirmado ou resolvido](#criado-já-confirmado-ou-resolvido).

## O que acontece quando um alerta é criado

No momento em que um alerta é criado, o OneUptime percorre estas etapas, nesta ordem:

1. **Ele recebe um número e um estado.** O número do alerta vem de um contador por projeto e é exibido com o seu prefixo (`ALT-42`). O alerta começa no seu estado de criação, a menos que o formulário, a API, um workflow ou o Pergunte à IA tenha escolhido outro.
2. **As regras de privacidade são executadas primeiro**, para que tudo o que vem depois saiba se o alerta é privado.
3. **Proprietários e rótulos são adicionados**: os que os critérios do monitor ou a solicitação indicam, depois os das regras de proprietário e de rótulos correspondentes.
4. **As regras de plantão adicionam suas políticas**, depois as regras de runbook iniciam os runbooks correspondentes.
5. **As regras de agrupamento o colocam em um episódio**, quando alguma corresponde. Veja [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes).
6. **As políticas de plantão são executadas.** Cada política do alerta aciona suas pessoas em paralelo; a falha de uma não interrompe as outras. Depois, a primeira regra de incidentes que corresponde declara um incidente a partir do alerta, na hora ou quando a espera dela termina.
7. **O feed e suas ferramentas de chat ficam sabendo.** Uma entrada **Alerta criado** é escrita em **Feed do alerta**, como sua primeira entrada, e os canais indicados por suas regras do Slack e do Microsoft Teams são avisados; uma regra pode criar um canal para o alerta. As regras veem os proprietários e os rótulos com que o alerta foi criado, então uma regra que pergunta quem é o proprietário de um alerta, ou como ele está rotulado, também o publica. O que foi dito sobre o alerta nesse meio-tempo, como os proprietários que acabaram de ser adicionados e quem foi acionado, vem depois de **Alerta criado** nesses canais. O acionamento do plantão nunca espera pelo Slack ou pelo Microsoft Teams: quando eles estão lentos, só essas mensagens atrasam, e um canal criado para o alerta adiciona as pessoas já acionadas quando sua regra adiciona os responsáveis de plantão.
8. **Os lembretes são agendados**, quando uma regra de lembrete corresponde, e o **OneUptime AI** investiga o alerta quando **Investigar novos alertas** está ativado em **Alertas → IA → Configurações**, e o corrige quando **Corrigir novos alertas automaticamente** está ativado. Veja [AI SRE](/docs/ai/ai-sre).

Um job em segundo plano avisa os proprietários do alerta cerca de um minuto depois de ele ser criado, todos os que ele tiver até lá, e o gatilho de workflow **Ao criar: Alerta** inicia qualquer workflow construído sobre ele.

As etapas 1 a 6 rodam na hora, no servidor que recebeu a criação. As etapas 7 e 8 rodam em um job em segundo plano, e cada worker roda um número fixo desses jobs por vez (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 por padrão). Em uma tempestade de alertas, eles esperam sua vez na fila, e um projeto com menos alertas novos vai primeiro. Um alerta resolvido antes de seu job rodar não ganha um canal próprio; sua mensagem **Alerta criado** ainda vai para os canais que suas regras indicam. Se esse servidor parar antes de os acionamentos terminarem, o job assume cerca de um minuto depois. Ele roda cada etapa que não terminou, e nada roda duas vezes: uma política que já acionou não aciona de novo.

Para tornar pessoas e equipes proprietárias do alerta desde a criação, de modo que esta notificação chegue a elas e não aos Proprietários do projeto, entregue-as junto com a criação: pela API, envie os ids delas em `miscDataProps`, como `{ "ownerUsers": ["<user id>"], "ownerTeams": ["<team id>"] }`, com `POST /api/alert`; em um workflow, escolha-as em **Usuários proprietários** e **Equipes proprietárias** de **Criar: Alerta (um registro)**; pelo MCP, passe `ownerUsers` e `ownerTeams` para `create_alert`. Uma solicitação cujo autor não pode adicionar esses proprietários é recusada antes de qualquer coisa ser salva. Os proprietários que uma solicitação separada adiciona depois da criação só ficam sabendo se forem adicionados dentro desse minuto.

### Criado já confirmado ou resolvido

Um alerta que começa em um estado posterior registra um problema do qual alguém já está cuidando, então não é tratado como uma nova emergência:

- **No seu estado confirmado ou depois dele**, nenhuma política de plantão é executada. O alerta mantém suas políticas, e seu feed diz em uma linha por que ninguém foi acionado. Ele pode entrar em um episódio aberto, mas nunca abre um, porque isso acionaria pelas políticas do episódio.
- **No seu estado resolvido ou depois dele**, o alerta terminou: não é agrupado em um episódio, nenhum runbook, remediação automática ou regra de incidentes atua sobre ele, o OneUptime AI não o investiga e nenhum canal do Slack ou do Microsoft Teams é criado para ele.

Suas regras, seus proprietários, seu feed e seu primeiro estado acontecem mesmo assim nos dois casos. Os incidentes seguem a mesma regra: veja [Declarado já confirmado ou resolvido](/docs/incidents/declaring-incidents#declarado-já-confirmado-ou-resolvido).

## Responder a um alerta

Abra o alerta. O cabeçalho mostra seu estado, sua gravidade, quanto tempo já dura, seus proprietários e o monitor e o episódio a que pertence, com os botões de que seu próximo passo precisa:

- **Confirmar** indica que alguém está cuidando dele. Impede que as políticas de plantão do alerta acionem o próximo nível.
- **Resolver** o encerra. O alerta sai de **Alertas ativos** e seus lembretes param.
- **Marcar como {{state}}** leva-o a um estado seu, como "Investigando". É o botão principal quando esse estado é o próximo da sua ordem; a seta do botão principal lista os outros estados.
- **Declarar incidente** abre um novo incidente pré-preenchido a partir do alerta, quando o problema se revela algo que afeta os usuários. Veja [Alertas vinculados](/docs/incidents/linked-alerts).

Mudar para outro estado pede uma confirmação, com uma nota privada opcional recolhida em **Adicionar uma nota privada**. Resolvê-lo pelo cabeçalho também recolhe **Adicionar a causa raiz**: por que aconteceu, que passa a ser a causa raiz do alerta e aquilo com que a investigação da OneUptime AI é comparada. O que cada estado faz está em [Estados e severidades de alertas](/docs/alerts/states-and-severities).

Enquanto trabalha nele, registre o que descobrir como **Notas privadas**, preencha suas páginas **Causa raiz** e **Remediação** e adicione **Proprietários**. O menu **Ações** do **Feed do alerta** também executa um runbook com **Executar runbook**, ou aciona mais pessoas com **Executar política de plantão**.

## O que cada página de um alerta mostra

| Seção do menu lateral | Páginas                                                                                                    |
| --------------------- | ---------------------------------------------------------------------------------------------------------- |
| **Visão geral** | **Visão geral** e **Linha do tempo de estado** |
| **Investigação** | **Descrição**, **Causa raiz**, **Remediação**, **Runbooks**, **Incidentes vinculados**, **Notas privadas** |
| **Equipe** | **Execuções de plantão** e **Proprietários**: quem foi acionado para o alerta e quem é o proprietário dele |
| **Notificações**         | **Logs de notificação** e **Atividade de IA**: cada mensagem enviada sobre o alerta e tudo o que a IA fez por ele |
| **Desenvolvedores**   | **Terraform**, **Crossplane**, **API**, **CLI** e **Assistentes de IA**: o alerta gerenciado por código                    |
| **Avançado** | **Campos personalizados**, **Configurações**, **Registros de auditoria**, **Excluir alerta** |

**Visão geral**, **Investigação** e **Equipe** ficam abertas; as outras seções ficam recolhidas até você clicar nelas.

- **Visão geral** — a linha de estados do cabeçalho mostra até onde o alerta chegou: abaixo de cada estado que ele alcançou, quando foi, quem ou o que o levou até lá e quanto tempo depois da criação. A duração fica ao lado da gravidade, e abaixo dos estados ficam os seus **Proprietários**, equipes primeiro, e o seu episódio. O cartão **O que aconteceu** abre a página — a descrição do alerta e a sua **Causa raiz** — depois o cartão **OneUptime AI**, com **Perguntar à OneUptime AI** no rodapé, e o **Feed do alerta** registra tudo o que aconteceu com o alerta. Quando um monitor criou o alerta, a seção **Detalhes da avaliação**, abaixo da causa raiz, nomeia os filtros que corresponderam e o que cada um encontrou, e **Mostrar detalhes** acrescenta um trecho da resposta e a própria verificação. Veja [O que um incidente ou alerta guarda da verificação](/docs/monitor/criteria-and-statuses#o-que-um-incidente-ou-alerta-guarda-da-verificação). Quando um monitor de métricas criou o alerta, o cartão de telemetria dele traça as métricas que o monitor observava em torno do início do alerta, com o valor com que o monitor as comparava desenhado como uma linha e os momentos do próprio alerta marcados: escolha outro intervalo de tempo, arraste sobre um gráfico para ampliar, ou mude e adicione métricas ali mesmo, e as outras abas seguem o mesmo intervalo. Quando um monitor de registros, traces ou exceções o criou, o cartão lista o que a consulta do monitor encontrou na janela que ele avaliou: escolha outro intervalo em torno do alerta, ou um seu, e todas as abas o seguem; arraste sobre o gráfico de volume para ampliar, e **Redefinir** volta ao que o monitor viu. Ao lado ficam o cartão **Recursos afetados**, com o seu monitor primeiro, o cartão **Detalhes do alerta** e as medições do alerta.
- **Linha do tempo de estado** — cada estado em que o alerta esteve, quando e por quanto tempo. Veja [A linha do tempo de estados](/docs/alerts/states-and-severities#a-linha-do-tempo-de-estados).
- **Descrição**, **Causa raiz**, **Remediação** — três páginas em Markdown. A página Causa raiz também traça as métricas por trás do alerta, como faz o cartão de telemetria da visão geral, para que você possa lê-las em qualquer intervalo em torno do alerta enquanto escreve por que ele disparou. Quando o alerta não guardou nenhum instantâneo de uma verificação de métricas (um criado à mão em um monitor de métricas, por exemplo), a página traça as métricas desse monitor como o monitor as lê agora, e avisa.
- **Incidentes vinculados** — os incidentes de que este alerta faz parte, com **Vincular incidente** e **Declarar incidente**.
- **Configurações** — **Quem pode ver este alerta**, com o interruptor **Alerta privado**, e **Lembretes**, com **Enviar lembretes**. Cada interruptor salva no momento em que você o alterna.

## Alertas privados

Um alerta privado só é visto por seus proprietários, ou seja, os usuários proprietários e os membros de suas equipes proprietárias, e pelos Administradores do projeto e Proprietários do projeto. Ninguém mais no projeto pode abri-lo.

Torne um alerta privado com **Alerta privado** em **Mais campos** no formulário de criação ou nos critérios de um monitor, com **Alertas → Regras → Regras de privacidade**, ou depois na página **Configurações** dele, que pergunta **Tornar este alerta privado?** antes de ocultá-lo. Se você não for nenhuma dessas pessoas, também perde o acesso.

Um episódio aberto por um alerta privado não é privado, então nunca mostra o título nem a descrição do alerta: onde o título ou a descrição os incluiriam, aparece "Private alert".

## Quem fica sabendo de um alerta

- **O plantão.** As políticas de plantão do alerta acionam suas pessoas, cada uma do jeito que configurou em **Configurações do usuário → Como me contatar**, na aba **Alertas**. Responder ao acionamento confirma o alerta, e os acionamentos param.
- **Seus proprietários.** Por e-mail, a menos que tenham escolhido outros canais em **Configurações do usuário → Configurações de notificação**, na aba **Alertas**: **Alerta criado**, **Estado do alerta alterado** e **Lembrete de alerta** ficam ativados por padrão, e **Nota do alerta publicada** e **Adicionado como proprietário do alerta** ficam desativados até que alguém os ative. Um alerta sem proprietários notifica, em vez disso, os Proprietários do projeto. Quem já foi alcançado pelo acionamento de plantão do alerta não é notificado de novo de que ele foi criado. Se o OneUptime parar enquanto envia uma notificação, as pessoas a quem ele ainda não tinha chegado a recebem quando o OneUptime voltar, alguns minutos atrasada, e ninguém a recebe duas vezes.
- **Suas ferramentas de chat.** **Alertas → Espaço de trabalho** contém as regras do Slack e do Microsoft Teams que publicam alertas e episódios em canais. Veja [Slack](/docs/workspace-connections/slack) e [Microsoft Teams](/docs/workspace-connections/microsoft-teams).
- **Quem foi avisado.** A **Visão geral** de um alerta tem um cartão **Quem foi avisado**: quem o OneUptime avisou sobre o alerta, por qual meio e o que falhou, conforme aconteceu, uma linha por pessoa e canal, com cada acionamento e notificação em **Mostrar detalhes**. Ele é lido de novo enquanto o alerta está aberto e mostra apenas o que você já pode ler: as notificações que você não pode abrir são contadas, nunca nomeadas.

## Solução de problemas

:::details Ninguém foi acionado para um novo alerta
Abra a página **Execuções de plantão** do alerta. Se estiver vazia, o alerta não tinha política de plantão: nenhuma foi escolhida no formulário nem nos critérios do monitor, e nenhuma regra de plantão correspondeu a ele. Se o alerta foi criado já confirmado ou resolvido, seu feed diz que ninguém foi acionado, e por quê.
:::

:::details O monitor continua falhando, mas nenhum alerta novo aparece
Um critério mantém um alerta aberto por vez. Até que esse alerta seja resolvido, o monitor não adiciona nada novo para o mesmo critério. Resolva-o, ou ative **Resolver alerta automaticamente** para que o monitor o resolva quando o critério deixar de corresponder.
:::

:::details Um colega consegue abrir um alerta que eu não encontro
O alerta provavelmente é privado. Peça a um Administrador do projeto que adicione você como proprietário ou que desative **Alerta privado** na página **Configurações** do alerta.
:::

## Próximos passos

:::cards
- [Estados e severidades de alertas](/docs/alerts/states-and-severities): O que confirmar e resolver fazem, e como adicionar seus próprios estados.
- [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes): Transforme uma enxurrada de alertas em uma única coisa a tratar.
- [Regras e configurações de alertas](/docs/alerts/settings): Acione, atribua, rotule e lembre automaticamente.
- [Alertas vinculados](/docs/incidents/linked-alerts): Vincule alertas ao incidente que os explica.
:::
