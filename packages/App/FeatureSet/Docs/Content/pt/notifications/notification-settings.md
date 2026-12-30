# Configurações de notificação

As configurações de notificação decidem quais novidades chegam até você sobre os registros que são seus, como um incidente, um monitor ou uma página de status, e sobre os seus próprios turnos de plantão, e por quais canais. Elas nunca acionam você: acionar é o papel das suas regras de plantão. Você as define em **Configurações do usuário → Configurações de notificação**, com um interruptor por evento e canal.

:::cards
- [Como as configurações funcionam](#como-as-configurações-funcionam): Um interruptor por evento e canal, enviado a cada método verificado.
- [Altere uma configuração](#altere-uma-configuração): Três cliques, salvos na hora.
- [O que fica ativado para um novo membro](#o-que-fica-ativado-para-um-novo-membro): Os padrões, aba por aba.
- [Menos e-mails](#menos-e-mails): Agrupe as rajadas, ou deixe de fora os de rotina.
:::

## Como as configurações funcionam

```mermaid title="Uma novidade sobre um registro seu, e para onde ela vai"
flowchart TB
    event["Uma novidade, como<br/>uma nota no seu<br/>incidente"] --> setting["A sua configuração<br/>para esse evento"]
    setting -->|"e-mail ativado"| emails["Cada endereço de<br/>e-mail verificado"]
    setting -->|"tudo desativado"| nothing["Nada é enviado"]
```

- Cada linha é um evento, e cada coluna um canal: E-mail, SMS, Chamada, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost e Webhook. Slack, Microsoft Teams e Mattermost só são colunas quando o projeto os conectou. Um canal que você ainda não configurou não é uma coluna: ele aparece em **Canais ainda não configurados**, acima das abas, como um link para configurá-lo.
- O WhatsApp só entrega mensagens aprovadas pela Meta, e o OneUptime as tem para as novidades sobre incidentes, alertas, episódios, monitores, sondas, agentes de IA, páginas de status, eventos de manutenção e a maioria dos turnos de plantão. As outras novidades, como o status de um SLO, uma chamada perdida, um caso de segurança ou ser adicionado como proprietário de um serviço, não têm interruptor de WhatsApp, e o cartão delas diz que o WhatsApp não está disponível. Elas chegam a você pelos seus outros canais.
- Um canal ativado envia para cada método verificado que você tem nele neste projeto, não só para um.
- Um canal ativado sem um método verificado por trás não envia nada. A coluna dele mostra **Configurar** abaixo do nome, e as chaves dele só podem ser desativadas. **Your setup checklist** também avisa sobre isso, em **Staying informed**.
- Uma novidade vai para os proprietários do registro: as pessoas indicadas como proprietárias e os membros das equipes proprietárias dele. Quando um registro não tem proprietários, ela vai para os Proprietários do projeto. Quem já foi alcançado pelo acionamento de plantão de um novo incidente, alerta ou episódio não é notificado de novo de que ele foi criado. Um evento sobre ter sido adicionado como proprietário vai só para a pessoa adicionada. Se o OneUptime parar enquanto envia uma novidade aos proprietários de um registro, as pessoas a quem ele ainda não tinha chegado a recebem quando o OneUptime voltar, alguns minutos atrasada, e ninguém a recebe duas vezes. O feed de um incidente, um alerta, um episódio ou um evento de manutenção nomeia, em **Mostrar proprietários**, os proprietários que uma novidade alcançou e os que não alcançou, com o motivo, por exemplo que a novidade está desativada nas configurações deles.
- Os casos de segurança não têm proprietários. Um caso novo vai para todos que podem ver os casos do projeto, na prioridade que cada um escolhe, e um caso atribuído vai para as pessoas a quem ele está atribuído. Veja [Casos de segurança](/docs/telemetry/security-cases#notificações).
- Todo e-mail para proprietários termina com um link "Manage notification preferences" que leva de volta a esta página.

## Altere uma configuração

:::steps
### Abra as suas configurações

Vá até **Configurações do usuário → Configurações de notificação**. As abas são **Incidentes**, **Alertas**, **Monitoramento**, **Páginas de status**, **Manutenção programada**, **Plantão** e **Segurança**.

### Encontre o evento

Cada aba tem um ou mais cartões, como **Episódios de incidentes** na aba **Incidentes**. Cada linha é um evento, com uma frase que diz quando ele é enviado. Acima dos cartões, a aba diz de quantos dos seus eventos você recebe avisos, e por quais canais.

### Clique em um canal

Clique na chave de um canal para ativá-lo, e de novo para desativá-lo. A primeira linha de um cartão, **Todos os eventos**, ativa ou desativa um canal para todos os eventos do cartão. Cada alteração é salva na hora, e o cartão mostra **Salvo**.
:::

## O que fica ativado para um novo membro

Quando você entra em um projeto, estes eventos começam ativados, por e-mail. Todo o resto começa desativado, e não envia nada até você ativar um canal.

| Aba | Ativados por e-mail | Desativados até você ativá-los |
| --- | --- | --- |
| **Incidentes** | **Incidente criado**, **Estado do incidente alterado**, **Lembrete de incidente**, **SLA de incidente violado**, **Episódio de incidente criado**, **Estado do episódio de incidente alterado**, **Incidente adicionado ao episódio de incidente**, e também por push: **Mencionado em um post-mortem** | **Nota de incidente publicada**, **Adicionado como proprietário do incidente**, **Atribuído a um incidente**, **Nota de episódio de incidente publicada**, **Adicionado como proprietário do episódio de incidente** |
| **Alertas** | **Alerta criado**, **Estado do alerta alterado**, **Lembrete de alerta**, **Episódio de alerta criado**, **Estado do episódio de alerta alterado**, **Alerta adicionado ao episódio de alerta** | **Nota do alerta publicada**, **Adicionado como proprietário do alerta**, **Nota do episódio de alerta publicada**, **Adicionado como proprietário do episódio de alerta** |
| **Monitoramento** | **Status da sonda alterado para o seu monitor**, **O monitor não tem sondas ativas**, **Status do SLO alterado**, **Adicionado como proprietário do SLO**, **Exceção atribuída a mim**, **Status da sonda alterado**, **Sonda uma versão principal atrás**, **Adicionado como proprietário da sonda**, **Adicionado como proprietário da tabela**, **Adicionado como proprietário do pipeline**, **Adicionado como proprietário de um serviço ou de infraestrutura**, **Orçamento de nuvem ultrapassa um limite**, **Adicionado como proprietário do painel**, **Adicionado como proprietário do fluxo de trabalho**, **Fluxo de trabalho falhando**, **Adicionado como proprietário do runbook**, **Adicionado como proprietário do grupo de monitores**, **Adicionado como proprietário do Runner**, **Status do Runner alterado**, **Token de API do XCP-ng prestes a expirar** | **Monitor criado**, **Status do monitor alterado**, **Adicionado como proprietário do monitor**, **Status do agente de IA alterado**, **Adicionado como proprietário do agente de IA**, **Relatório de custos de nuvem** |
| **Páginas de status** | **Minha nota pública aprovada ou rejeitada**, e também por push: **Nota pública aguardando minha aprovação** | **Página de status criada**, **Anúncio da página de status publicado**, **Adicionado como proprietário da página de status** |
| **Manutenção programada** | **Lembrete de manutenção** | **Evento de manutenção criado**, **Estado da manutenção alterado**, **Nota de manutenção publicada**, **Adicionado como proprietário da manutenção** |
| **Plantão** | **Você entra no plantão**, **Você é o próximo no plantão**, **Você sai do plantão**, **Adicionado à política de plantão**, **Removido da política de plantão**, **Chamada perdida**, **Adicionado como proprietário da política de plantão**, **Adicionado como proprietário do agendamento de plantão**, **Adicionado como proprietário da política de chamadas recebidas**, e também por push: **Antes de o meu turno de prevenção começar**, **O meu próximo turno de prevenção é reatribuído** | Nenhum |
| **Segurança** | **Adicionado como proprietário do repositório de dados**, e também por push: **Novo caso de segurança** (casos High e Crítico), **Caso de segurança atribuído a mim**, **Etapa de playbook aguardando minha aprovação**, **Meta de resposta de caso de segurança**, **Tarefa de caso de segurança atribuída a mim**, **Etapa de caso de segurança deixou de se sustentar**, **O OneUptime AI entregou um caso de segurança às pessoas**, **Uma caçada encontrou eventos de segurança** | Nenhum |

> [!IMPORTANT]
> **Status do monitor alterado** começa desativado. Para saber quando um monitor seu cai ou volta, ative-o na aba **Monitoramento**.

**Adicionado como proprietário de um serviço ou de infraestrutura**, no cartão **Serviços e infraestrutura**, é um único interruptor para cada serviço, aplicação RUM, banco de dados, fila, host, cluster, recurso de nuvem e outra parte da infraestrutura da qual você se torna proprietário. A mensagem diz de qual se trata.

**Adicionado como proprietário do grupo de monitores**, no cartão **Monitores**, e **Adicionado como proprietário do Runner**, no cartão **Painéis e automação**, avisam você quando alguém o adiciona como proprietário de um grupo de monitores ou de um Runner.

**Status do Runner alterado**, no cartão **Painéis e automação**, avisa você uma vez quando um Runner do qual você é proprietário fica offline, depois de 5 minutos sem heartbeat, e uma vez quando ele volta. Um Runner que fica caindo e voltando avisa você uma vez, não a cada vez. Um Runner sem proprietários avisa os Proprietários do projeto. Depois que o próprio OneUptime ficou fora do ar, os Runners têm 5 minutos para se reconectar antes que algum seja dado como offline.

**Fluxo de trabalho falhando**, no cartão **Painéis e automação**, avisa você uma vez quando um fluxo de trabalho do qual você é proprietário começa a falhar, e uma vez quando ele volta a funcionar. Um fluxo de trabalho que falha de vez em quando avisa você uma vez, não a cada vez. Um fluxo de trabalho sem proprietários avisa os Proprietários do projeto. Veja [Saber quando um workflow falha](/docs/workflows/runs-and-logs#saber-quando-um-workflow-falha).

**Sonda uma versão principal atrás**, no cartão **Sondas**, avisa você uma vez quando uma sonda personalizada da qual você é proprietário fica uma versão principal ou mais atrás do OneUptime, com o que falta a ela até ser atualizada. Uma sonda sem proprietários avisa os Proprietários do projeto.

## Os seus turnos

A aba **Plantão** é sobre você e sobre os registros de plantão que são seus:

- **Você entra no plantão**, **Você é o próximo no plantão** e **Você sai do plantão** acompanham os seus turnos nas escalas de plantão em que você está. Numa camada com horário ativo, eles acompanham a vez, não cada janela dela: você entra no plantão quando a primeira janela abre e sai quando a última fecha. Para ser avisado antes de cada janela, use **Antes de o meu turno de prevenção começar**.
- **Adicionado à política de plantão** e **Removido da política de plantão** avisam quando uma política de plantão começa ou deixa de acionar você: quando uma das regras de escalonamento dela nomeia você ou deixa de nomear, quando você entra no projeto, e quando você entra em uma equipe que uma das regras dela nomeia ou sai dela. Entrar ou sair avisa você uma vez por política, com cada regra dela que mudou. Ser tirado de uma regra ou sair de uma equipe só avisa se, dois minutos depois, nada mais nessa política aciona você. Ao passar para outra regra ou outra equipe, você só fica sabendo da nova. Nada é enviado antes de você entrar em um projeto, nem quando você é removido de um.
- **Antes de o meu turno de prevenção começar** envia lembretes antes dos seus turnos (1 dia antes por padrão), nos horários que você escolhe logo abaixo ou em **Configurações do usuário → Perfil e calendário → Feed de calendário**, e **O meu próximo turno de prevenção é reatribuído** avisa quando outra pessoa cobre um turno sobre o qual você foi lembrado. Veja [Feeds de calendário](/docs/on-call/calendar-feeds#lembretes-e-avisos-de-reatribuição).
- **Chamada perdida**, no cartão **Políticas de chamadas recebidas**, avisa os proprietários de uma política de chamadas recebidas que alguém ligou e não falou com ninguém. Veja [Política de chamadas recebidas](/docs/on-call/incoming-call-policy#chamadas-perdidas).
- **Adicionado como proprietário da política de plantão**, **Adicionado como proprietário do agendamento de plantão** e **Adicionado como proprietário da política de chamadas recebidas** avisam quando você se torna proprietário de um deles, por uma regra de proprietários ou por uma pessoa na página Proprietários dele.

## Casos de segurança

A aba **Segurança** é sobre os casos de segurança que você pode ver:

- **Novo caso de segurança** tem uma prioridade embaixo do nome: a prioridade mais baixa que um caso precisa ter para notificar você. Ela é **Alta e acima**, a menos que você escolha **Somente Crítica**, **Média e acima**, **Baixa e acima** ou **Todos os casos**.
- **Caso de segurança atribuído a mim** acompanha os casos atribuídos a você e às equipes de que você faz parte.
- **Etapa de playbook aguardando minha aprovação** pede que você aprove ou rejeite uma etapa de playbook em um caso no qual você pode aprovar etapas.

Veja [Casos de segurança](/docs/telemetry/security-cases#notificações).

## Aprovação de notas públicas

O cartão **Aprovação de notas públicas**, na aba **Páginas de status**, trata das notas públicas que aguardam aprovação antes de serem publicadas, num projeto que a exige:

- **Nota pública aguardando minha aprovação** avisa você de que uma nota pública, ou a edição de uma, aguarda uma etapa que você aprova, pelo seu nome ou por meio de uma equipe. Você não é consultado sobre uma nota que enviou, nem sobre uma etapa depois de uma que aprovou. Você é consultado sobre cada etapa uma vez: quando a nota chega a ela, ou quando você passa a ser um dos aprovadores dela enquanto a nota aguarda, porque as etapas de aprovação mudaram ou você entrou em uma equipe que uma etapa nomeia. Ela começa ativada por e-mail e por push, e **Email Rollup** nunca a retém: os clientes para quem a nota é escrita estão esperando por ela.
- **Minha nota pública aprovada ou rejeitada** avisa você de que uma nota que você enviou para aprovação foi aprovada e publicada, ou rejeitada, com o motivo. Ela começa ativada por e-mail.

Veja [Aprovação de notas públicas](/docs/incidents/notes-owners-and-feed#aprovação-de-notas-públicas).

## Menos e-mails

Esses interruptores decidem quais novidades chegam até você, não quantos e-mails elas somam. **Configurações do usuário → Preferências de e-mail** tem dois cartões para isso, ambos só para você, neste projeto:

- **Email Rollup** junta uma rajada de novidades em um só e-mail: as primeiras continuam chegando uma a uma, e o resto junto alguns minutos depois.
- **Fewer routine emails** desativa, com **Reduce routine emails**, os e-mails sobre notas, novos proprietários, novos monitores e páginas de status, inclusões em episódios e mudanças em políticas de plantão.

Veja [Resumo de notificações](/docs/emails/notification-rollup).

## Solução de problemas

:::details Um interruptor está ativado, mas nada chega
Confira se você tem um método verificado nesse canal em **Configurações do usuário → Métodos de notificação**. Para SMS, chamadas, WhatsApp e Telegram, o projeto também precisa ter o canal ativado.
:::

:::details Não há interruptor de WhatsApp para uma novidade
O WhatsApp só entrega mensagens aprovadas pela Meta, e o OneUptime não tem nenhuma para essa novidade, então o cartão dela diz que o WhatsApp não está disponível. Escolha outro canal para ela, como SMS ou Push.
:::

:::details Sou proprietário de um monitor, mas nunca sei quando ele cai
**Status do monitor alterado** começa desativado. Ative um canal para ele, na aba **Monitoramento**.
:::

:::details Continuo recebendo e-mails depois de desativar tudo
Os acionamentos seguem as suas regras de plantão, não esses interruptores, e e-mails de login, segurança e cobrança não são novidades sobre registros. Cada projeto tem as próprias configurações, então confira o projeto de onde o e-mail veio. Veja [Como me contatar](/docs/notifications/on-call-rules).
:::

## Próximos passos

:::cards
- [Métodos de notificação](/docs/notifications/notification-methods): Adicione os métodos para os quais as suas configurações enviam.
- [Como me contatar](/docs/notifications/on-call-rules): Decida como um acionamento chega até você.
- [Resumo de notificações](/docs/emails/notification-rollup): Menos e-mails, mais completos, durante uma rajada.
- [Como o OneUptime chega até você](/docs/notifications/index): Como métodos, regras e configurações se encaixam.
:::
