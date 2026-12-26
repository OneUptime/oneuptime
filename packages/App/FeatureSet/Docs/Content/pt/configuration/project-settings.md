# Configurações do projeto

As configurações do projeto reúnem o que vale para o projeto inteiro: o nome dele, as ferramentas a que se conecta, as chaves, como as pessoas entram, a cobrança e a trilha de auditoria. Quase tudo você configura uma vez e revisita raramente. Esta página é um mapa delas e cobre as configurações que não têm página própria: os detalhes do projeto, os rótulos e a exclusão do projeto.

:::cards
- [Encontrar uma configuração](#encontrar-uma-configuração): O que cada seção do menu lateral contém.
- [Os detalhes do projeto](#os-detalhes-do-projeto): O nome, o ID e o acesso do suporte.
- [Nomes únicos](#nomes-únicos): Se dois registros do mesmo tipo podem ter o mesmo nome.
- [Produtos](#produtos): Os produtos que este projeto mostra e os que ele oculta.
- [Rótulos](#rótulos): Marcadores para recursos, permissões e regras.
- [Excluir o projeto](#excluir-o-projeto): O que exige, e o que vai junto.
:::

## Abrir as configurações do projeto

Acesse **Produtos → Configurações → Configurações do projeto**. O menu lateral agrupa as páginas em seções, e só **Básico** começa aberta: clique no título de uma seção para abri-la. Uma seção se abre sozinha em qualquer página dela.

```mermaid title="O que as configurações do projeto reúnem"
flowchart LR
    settings["Configurações do projeto"] --> project["O projeto: detalhes,<br/>rótulos, importações"]
    settings --> connect["O que ele conecta:<br/>chat, telemetria, IA"]
    settings --> access["Quem entra: chaves,<br/>domínios, login"]
    settings --> records["Dinheiro e registros:<br/>cobrança, auditoria"]
```

## Antes de começar

- **Uma função que pode mudar o projeto.** Proprietários do projeto e Administradores do projeto mudam a maioria dessas configurações. Cobrança, canais de notificação e a exclusão do projeto exigem mais, como cada seção diz.
- **No OneUptime Cloud, o plano que inclui uma configuração.** Algumas configurações precisam de um plano: veja [Configurações que precisam de um plano](/docs/configuration/billing#configurações-que-precisam-de-um-plano).

## Encontrar uma configuração

| Seção | Páginas | Onde ler mais |
| --- | --- | --- |
| **Básico** | **Projeto**, **Produtos**, **Rótulos**, **Conectar fontes de dados**, **Integração de membros** | [Os detalhes do projeto](#os-detalhes-do-projeto), [Nomes únicos](#nomes-únicos), [Produtos](#produtos), [Rótulos](#rótulos) |
| **Espaço de trabalho** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Regras de notificação**, **Videochamadas** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Videochamadas](/docs/workspace-connections/video-calls) |
| **Telemetria e APM** | **Chaves de ingestão**, **Retenção de dados**, **Privacidade e limpeza**, **Uso** | [Chaves de ingestão](/docs/telemetry/ingestion-keys), [Retenção de dados](/docs/telemetry/data-retention), [Filtros de descarte e regras de mascaramento](/docs/telemetry/drop-filters-and-scrub-rules), [Uso de telemetria](/docs/telemetry/usage) |
| **Notificações** | **Canais de notificação**, **Logs de notificação**, **Aplicativos móveis** | [Notificações](#notificações) |
| **IA** | **Recursos de IA**, **Provedores LLM**, **Créditos de IA**, **Servidor MCP**, **Servidores MCP externos**, **Resultados de IA**, **Atividade de IA** | [Provedores de LLM](/docs/ai/llm-provider), [Servidores MCP externos](/docs/ai/external-mcp-servers), [Servidor MCP](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#controle-de-custos) |
| **Avançado** | **Domínios**, **Chaves de API**, **Importar de outra ferramenta** | [Domínios personalizados](/docs/status-pages/branding-and-domains#domínios-personalizados), [Chaves de API](/docs/permissions/index#chaves-de-api), [Migrar do Opsgenie](/docs/moving-to-oneuptime/opsgenie) e os outros guias de migração |
| **Cobrança e faturas** | **Cobrança**, **Faturas** | [Cobrança e uso](/docs/configuration/billing) |
| **Segurança** | **SSO**, **SCIM**, **Registros de auditoria** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Registros de auditoria](/docs/configuration/audit-logs), [Exportação do registro de auditoria](/docs/configuration/audit-log-export) |
| **Zona de perigo** | **Excluir projeto** | [Excluir o projeto](#excluir-o-projeto) |

**Cobrança e faturas** e **Créditos de IA** só existem no OneUptime Cloud: uma instalação auto-hospedada não tem cobrança.

## Os detalhes do projeto

**Configurações do projeto → Básico → Projeto** tem os cartões do projeto: **Detalhes do projeto**, **Nomes únicos** e, no OneUptime Cloud, **Acesso do suporte ao cliente**.

**Detalhes do projeto** mostra o nome do projeto e o ID dele:

- **Nome do projeto**: clique em **Editar: Projeto** para renomear o projeto. Um nome tem pelo menos 2 caracteres. Renomear exige um Proprietário do projeto, ou a permissão para editar o projeto ou para gerenciar a cobrança.
- **ID do Projeto**: copie-o para a API, a CLI e o Terraform, ou quando escrever ao suporte.
- **Data Residency**: no OneUptime Cloud, onde os dados do seu projeto devem ficar, quando o OneUptime registrou isso. Só o OneUptime define esse valor.

**Acesso do suporte ao cliente**, no OneUptime Cloud, decide se a equipe de suporte do OneUptime pode abrir o projeto. Ative **Permitir que o suporte da OneUptime acesse este projeto** quando quiser ajuda: o OneUptime pergunta antes, porque o suporte poderá ver e mudar tudo no projeto, e você clica em **Deixar o suporte entrar**. Desative quando terminarem: isso é salvo na hora. Proprietários do projeto e Administradores do projeto mudam essa opção.

## Nomes únicos

**Nomes únicos**, em **Configurações do projeto → Básico → Projeto**, decide se dois registros do mesmo tipo podem ter o mesmo nome no projeto. Enquanto **Exigir nomes únicos** está ativado, o OneUptime recusa um nome que outro registro do mesmo tipo já tem, seja ele digitado aqui, enviado pela API ou definido no Terraform, e independentemente de maiúsculas e espaços: `API Health Check` e `api health check` são um só nome. O botão salva assim que você o aciona. Proprietários do projeto e Administradores do projeto mudam essa opção.

Ele vem ativado em um projeto novo. Um projeto que já existia antes o mantém desativado, porque os clientes da API e as configurações do Terraform do projeto podem depender de nomes que se repetem: ative-o quando estiver pronto.

Abaixo do botão, o cartão lista cada nome que o projeto já tem mais de uma vez, tipo por tipo, com um link para cada registro e o dia em que ele foi criado. Um orçamento do OpenStack abre na página **Gastos** da sua nuvem, e um resumo de espaço de trabalho na aba **Resumo** da sua página do Slack, do Microsoft Teams, do Mattermost ou do Matrix. Os agentes de IA não têm página no painel, então o cartão os nomeia sem link e avisa isso. Ativar o botão não recusa nada do que existe: esses registros continuam funcionando até que alguém os renomeie, e só um registro novo ou uma renomeação precisa de um nome próprio. Salvar um registro de novo com o próprio nome, com quaisquer maiúsculas, não é uma renomeação.

A própria lista de cada tipo também marca esses registros, com **Mesmo nome que outro item do tipo monitor** (ou modelo, chave etc.) e o dia em que cada um foi criado, e diz acima da lista quantos são. Uma lista marca só os registros que você pode abrir.

Seja qual for a posição do botão, um formulário avisa enquanto você digita um nome que outro registro do mesmo tipo já tem, com um link para esse registro. Enquanto o botão está ativado, o aviso também diz que salvar seria recusado.

O botão vale para os tipos que você nomeia e escolhe pelo nome: monitores, grupos de monitores, sondas, SLOs, os modelos de incidente, alerta, manutenção e página de status, chaves de API, chaves de ingestão, funções personalizadas, provedores de LLM, pipelines, orçamentos e conexões. Eventos e registros do que aconteceu repetem os nomes de propósito e ficam de fora: incidentes, alertas, episódios, eventos de manutenção e anúncios de página de status, assim como o que o OneUptime descobre, como hosts e pods. Equipes, rótulos, políticas de plantão, escalas de plantão, páginas de status, fluxos de trabalho e alguns outros tipos têm um nome próprio em todo projeto, seja qual for a posição do botão.

Quando o OneUptime dá nome a um registro por você, como um monitor criado a partir de uma recomendação ou um importado, e o nome já está em uso, ele acrescenta um número em vez de recusá-lo: `API Health Check 2`.

## Produtos

**Configurações do projeto → Básico → Produtos** escolhe os produtos que este projeto mostra no menu **Produtos**, no Início e na lista da pesquisa. Cada produto tem um botão que salva assim que você o aciona: ativado, mostra o produto. Usuários, Equipes e Configurações do projeto são sempre mostrados, e **Mostrar todos os produtos** mostra todos de novo.

Um produto oculto não é desativado. Ele vai para **Mais produtos**, a última linha do menu **Produtos**: a pesquisa ainda o encontra, suas páginas e sua API continuam funcionando, e seus dados continuam chegando. Quem o fixou mantém a fixação.

Em um servidor auto-hospedado, um administrador master também pode desativar um produto para todos os projetos, em **Configurações → Produtos** no Admin Dashboard (veja [Execute só o que você precisa](/docs/installation/docker-compose#execute-só-o-que-você-precisa)). Um produto assim não tem botão aqui: ele mostra **Desativado neste servidor**, com quem pode ativá-lo.

Todos os produtos são mostrados até que alguém os oculte aqui. Nenhum produto é ocultado sozinho: o que um Proprietário do projeto ou Administrador do projeto disse no Início que o projeto veio fazer só prepara os primeiros passos ali, e um produto ainda não configurado continua no seu lugar no menu.

Cada produto diz o que ele é para este projeto: **Em uso**, **Não configurado** ou, no OneUptime Cloud, o plano de que precisa. Quando um produto oculto começa a receber dados, o Início avisa os Proprietários do projeto e os Administradores do projeto e oferece **Mostrar** ou **Manter oculto**.

Os Proprietários do projeto, os Administradores do projeto e quem pode editar o projeto a alteram; todos os outros no projeto podem vê-la.

Em **Monitores**, a chave **Grupos de monitores** adiciona os grupos de monitores ao menu Monitores. Ela vem desativada em um projeto novo, salva quando você a aciona, e desativá-la não exclui nenhum grupo. Alterá-la exige o papel Proprietário do projeto, ou um papel personalizado com a permissão Edit Project ou Manage Billing. Veja [Grupos de monitores](/docs/monitor/monitor-groups).

## Rótulos

Rótulos são marcadores que você coloca em monitores, incidentes, páginas de status e outros recursos. Eles filtram e agrupam listas, e limitam até onde chegam as permissões de uma equipe e as regras do projeto.

:::steps
### Abrir os rótulos

Acesse **Configurações do projeto → Básico → Rótulos**.

### Criar um rótulo

Clique em **Criar: Rótulo**. Dê a ele um **Nome** e, se quiser, uma **Descrição**. **Cor do Rótulo** já vem escolhida, uma cor que nenhum rótulo da página usa ainda: escolha outra se preferir. Clique em **Criar: Rótulo** para salvá-lo.
:::

No OneUptime Cloud, criar e mudar rótulos exige o plano Growth. Veja [Rótulos](/docs/permissions/index#rótulos) para entender como os rótulos limitam permissões, e [Regras de rótulos e proprietários](/docs/configuration/label-and-owner-rules) para rotular recursos quando são criados.

Em uma lista, os rótulos de um registro aparecem um abaixo do outro; quando há mais de quatro, aparecem os três primeiros com um link para os demais. Onde quer que rótulos sejam listados (nas listas, na página de um registro e em todo seletor de rótulos), eles ficam em ordem natural: primeiro os rótulos cujo nome começa com um número, na ordem desse número (`2. Team` antes de `10. Owner`), depois os demais em ordem alfabética, sem diferenciar maiúsculas e minúsculas. Para escolher a ordem dos seus rótulos, comece o nome deles com um número, como `1. Category` e `2. Subcategory`.

### Arquivar um rótulo

Para aposentar um rótulo, arquive-o pelo menu **⋯** da sua linha em vez de excluí-lo. Tudo o que tem o rótulo o mantém e você ainda pode filtrar por ele, mas ninguém pode adicioná-lo a mais nada: todo seletor de rótulos o deixa de fora, e a API, o Terraform e o MCP o recusam. A caixa de diálogo lista as regras e permissões configuradas para usar o rótulo, que continuam usando-o até que você as altere. Os rótulos arquivados são listados à parte, na seção recolhida **Rótulos arquivados**, onde **Desarquivar** devolve um. **Excluir** lista primeiro tudo de onde o rótulo seria removido e oferece **Arquivar em vez disso**.

**Usado por**, no menu da linha de um rótulo, conta os registros de cada tipo que levam o rótulo e os abre uma página por vez. Os registros que você não pode abrir são contados, não nomeados.

Um rótulo que tem o mesmo nome que outro rótulo, de antes de os nomes precisarem ser diferentes, é marcado com **Mesmo nome que outro rótulo**, e a lista diz quantos são: compare onde cada um é usado, com **Usado por**, e depois renomeie um com **Renomear** na linha dele.

## Notificações

**Configurações do projeto → Notificações** reúne como o projeto envia notificações:

- **Canais de notificação**: o cartão **Canais de notificação** ativa ou desativa SMS, chamadas telefônicas, WhatsApp e Telegram para o projeto. Os quatro começam desativados. Quem os ativa é um Proprietário do projeto, um **Administrador de cobrança** ou alguém com **Manage Billing**. A página também reúne, recolhidos em **Mais configurações**, como os membros são acionados por padrão, em **Sequência padrão para novos membros** e **Telefone para quem está de plantão** (veja [A sequência padrão](/docs/notifications/on-call-rules#a-sequência-padrão)), se as chamadas de plantão distinguem a caixa postal de uma pessoa, em **Caixa postal nas chamadas de plantão** (veja [Caixa postal nas chamadas de plantão](/docs/self-hosted/twilio-integration#caixa-postal-nas-chamadas-de-plantão)), o que as chamadas de plantão dizem no lugar do título, em **Mensagem das chamadas** (veja [O que uma chamada diz](/docs/notifications/on-call-rules#o-que-uma-chamada-diz)), os servidores de e-mail próprios do projeto, em **Configurações SMTP Personalizadas** (veja [SMTP](/docs/emails/smtp)), e a conta Twilio própria dele (veja [Integração do Twilio](/docs/self-hosted/twilio-integration)). No OneUptime Cloud, ela mostra o saldo que paga essas mensagens: veja [Saldos pré-pagos](/docs/configuration/billing#saldos-pré-pagos).
- **Logs de notificação**: cada notificação que o projeto enviou, com uma aba por canal: **E-mail**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Chamada**, **Push** e **Espaço de trabalho**. A aba **Webhook** guarda de cada endereço apenas o esquema e o host: o resto é o segredo do webhook. O que cada status significa: [Logs de notificação](/docs/notifications/notification-logs).
- **Aplicativos móveis**: onde obter os aplicativos para iOS e Android. Veja [Visão geral dos aplicativos](/docs/mobile-desktop-apps/index).

## Excluir o projeto

Excluir um projeto exclui tudo o que há nele, para todos os membros: monitores, incidentes, páginas de status e configuração de plantão na hora, e a telemetria em até um dia. Nada o traz de volta.

:::steps
### Abrir a zona de perigo

Acesse **Configurações do projeto → Zona de perigo → Excluir projeto**.

### Clicar em Excluir: Projeto

Clique em **Excluir: Projeto**. Uma caixa de diálogo pede confirmação.

### Digitar o nome do projeto

Digite o nome exatamente como ele é. **Excluir: Projeto** fica bloqueado até você fazer isso. No OneUptime Cloud, a caixa de diálogo também pergunta por que você está saindo: a resposta é opcional.

### Confirmar

Clique em **Excluir: Projeto**. O OneUptime exclui o projeto e tira você dele.
:::

> [!CAUTION]
> A exclusão do projeto não pode ser desfeita. Ela exige um Proprietário do projeto, ou a permissão para excluir o projeto.

No OneUptime Cloud, excluir o projeto é a forma de cancelar o plano dele: a cobrança para quando o projeto é excluído. Um projeto cobrado por um marketplace de nuvem recebe uma última cobrança pelo uso, e a compra no marketplace continua ativa até você cancelá-la lá.

## Solução de problemas

:::details Parece faltar uma seção do menu lateral
Todas as seções, exceto **Básico**, começam recolhidas. Clique no título da seção para abri-la. Em uma instalação auto-hospedada não há a seção **Cobrança e faturas** nem a página **Créditos de IA**.
:::

:::details Editar: Projeto está bloqueado
Renomear o projeto exige um Proprietário do projeto, ou a permissão para editar o projeto ou para gerenciar a cobrança. O botão bloqueado indica a permissão de que você precisa.
:::

:::details Excluir: Projeto continua bloqueado na caixa de diálogo
Digite o nome do projeto exatamente como a caixa de diálogo o mostra: maiúsculas e minúsculas contam.
:::

:::details Um nome é recusado porque o projeto exige nomes únicos
Outro registro do mesmo tipo tem esse nome, independentemente de maiúsculas e espaços. Escolha outro nome, ou renomeie o outro registro primeiro: **Nomes únicos**, em **Configurações do projeto → Básico → Projeto**, lista os nomes que o projeto tem mais de uma vez, com um link para cada registro. Se só um registro arquivado tem o nome, desarquive esse registro ou escolha outro nome.
:::

## Próximos passos

:::cards
- [Convidar pessoas](/docs/permissions/inviting-people): Trazer sua equipe para o projeto.
- [Cobrança e uso](/docs/configuration/billing): Seu plano, formas de pagamento, faturas e uso.
- [Registros de auditoria](/docs/configuration/audit-logs): Ver quem mudou o quê no projeto.
- [SSO](/docs/identity/sso): Deixar as pessoas entrarem com seu provedor de identidade.
:::
