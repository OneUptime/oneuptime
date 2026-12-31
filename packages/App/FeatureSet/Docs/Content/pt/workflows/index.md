# Visão geral dos workflows

Os workflows automatizam o trabalho no OneUptime sem código. Você coloca blocos em um canvas, liga um ao outro, e o workflow roda sozinho sempre que o seu gatilho dispara: um incidente é criado, um agendamento chega ao horário, outra ferramenta chama uma URL ou chega um e-mail. Use-os para conectar o OneUptime ao resto do seu stack e para cuidar do acompanhamento de rotina enquanto você trabalha no problema em si. Para escolher entre um workflow, um runbook, um playbook e uma regra de IA, veja [Qual devo usar?](/docs/introduction/which-one#fluxo-de-trabalho-runbook-playbook-ou-regra-de-ia).

:::cards
- [Criar um workflow](/docs/workflows/authoring): Crie um workflow e depois adicione, ligue e configure os blocos no canvas.
- [Gatilhos](/docs/workflows/triggers): Inicie um workflow manualmente, por agendamento, por webhook, por e-mail ou por um evento do OneUptime.
- [Componentes](/docs/workflows/components): Todos os blocos que você pode adicionar, de chamadas de API a registros do OneUptime.
- [Execuções](/docs/workflows/runs-and-logs): Veja o que cada execução fez, passo a passo.
:::

## Como um workflow funciona

Todo workflow tem três partes:

1. **Um gatilho** — o que inicia o workflow: uma execução manual, um agendamento, uma chamada de webhook, um e-mail recebido ou um evento no OneUptime, como um novo incidente. Todo workflow tem exatamente um.
2. **Componentes** — o que o workflow faz: enviar uma mensagem, chamar uma API, verificar uma condição, criar ou atualizar um registro do OneUptime.
3. **Ligações** — as linhas que você desenha de um bloco para o próximo. Elas decidem o que roda depois do quê.

Quando o gatilho dispara, o OneUptime inicia uma **execução**. Cada bloco termina tomando uma das suas saídas, como **Sucesso** ou **Erro**, **Sim** ou **Não**, e só os blocos ligados a essa saída rodam em seguida. Quando nenhum bloco está ligado à saída que um bloco tomou, esse caminho termina. A execução é salva com o seu status, o caminho percorrido e o que cada bloco recebeu e devolveu.

```mermaid title="O que acontece quando um workflow roda"
flowchart TB
    subgraph starts["O que inicia uma execução"]
        direction LR
        manual["Executar fluxo de trabalho"]
        schedule["Agendamento"]
        webhook["Chamada de webhook"]
        email["E-mail recebido"]
        event["Evento do OneUptime"]
    end
    starts --> trigger["Bloco de gatilho"]
    trigger --> wired{"Saída ligada a um bloco?"}
    wired -->|"Sim"| block["Esse bloco roda"]
    block -->|"toma uma das suas saídas"| wired
    wired -->|"Não"| saved["Execução salva com os passos e o log"]
```

Você monta tudo isso visualmente, em um canvas. A maioria dos workflows não precisa de código nenhum; quando algum precisa, um bloco **Executar JavaScript personalizado** roda algumas linhas de JavaScript.

## O que dá para fazer com workflows

- **Conectar o OneUptime às suas outras ferramentas** — publicar no Slack, Microsoft Teams, Discord, Telegram, IRC ou Mattermost, criar tickets no Jira ou enviar uma requisição para qualquer API do seu stack.
- **Reagir ao que acontece no OneUptime** — quando um incidente é criado, avisar o canal certo e abrir um ticket automaticamente.
- **Rodar tarefas agendadas** — a cada cinco minutos, toda noite, toda segunda de manhã.
- **Receber dados de fora** — deixar outros sistemas iniciarem um workflow chamando a URL dele ou mandando e-mail para o endereço dele.
- **Reutilizar automações comuns** — monte uma vez e inicie a partir de qualquer outro workflow com um bloco **Executar outro fluxo de trabalho**.

## Termos principais

As palavras usadas em todo o OneUptime estão no [Glossário](/docs/introduction/glossary).

| Termo                  | O que significa                                                                                                    |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------ |
| **Fluxo de trabalho**           | A automação inteira: um nome, um canvas de blocos e uma chave para ligá-la ou desligá-la.                          |
| **Gatilho**            | O primeiro bloco. Ele decide quando o workflow roda. Todo workflow tem exatamente um.                              |
| **Componente**         | Qualquer outro bloco: envia uma mensagem, faz uma requisição, verifica uma condição ou altera um registro.         |
| **Saída**              | Um ponto na parte de baixo de um bloco, como **Sucesso** ou **Erro**. As linhas que saem dele levam aos próximos blocos. |
| **Execução**           | Uma execução do workflow, salva com o status, os horários e o que cada bloco fez.                                  |
| **Variável global**    | Um valor, como uma chave de API, que você salva uma vez e usa em qualquer workflow do projeto.                     |

## Antes de começar

- **Um plano que inclua workflows.** No OneUptime Cloud, os workflows exigem o plano **Growth** ou superior, e cada plano permite um número de execuções a cada 30 dias — veja [Limites do plano](/docs/workflows/configuration#limites-do-plano). Instalações self-hosted sem cobrança não têm nenhum desses limites.
- **Permissão para montar.** Criar e alterar workflows exige **Administrador de fluxos de trabalho**, **Administrador do projeto** ou **Proprietário do projeto**, ou um papel personalizado com as permissões correspondentes. Um **Membro de fluxos de trabalho** pode abrir workflows e executá-los manualmente, mas não alterá-los. Veja [Permissões](/docs/workflows/configuration#permissões).

## Onde encontrar os workflows no OneUptime

Abra **Produtos** na barra superior e escolha **Fluxos de trabalho**, em **Painéis e automação**. O menu dele tem:

- **Fluxos de trabalho** — a sua lista de workflows. Crie um novo ou abra um existente.
- **Variáveis globais** — valores compartilhados por todos os seus workflows.
- **Execuções** — o histórico de execuções de todos os workflows do projeto.
- **Configurações → Regras de Rótulos** e **Regras de proprietário** — rotule os novos workflows e atribua os proprietários deles automaticamente.
- **Avançado → Arquivado** — os workflows que você arquivou. Eles nunca rodam e ficam fora da lista; desarquive-os por aqui. Veja [Arquivar um workflow](/docs/workflows/configuration#arquivar-um-workflow).
- **Desenvolvedores** — como gerenciar os workflows com Terraform, a API ou um assistente de IA.

Abra um workflow específico e o menu dele tem:

- **Visão geral** — nome, descrição, rótulos e a chave **Habilitado**.
- **Construtor** — o canvas onde você projeta o workflow, com a chave **Habilitado** no topo.
- **Variáveis do fluxo** — valores que valem só para esse workflow.
- **Execuções** — cada execução desse workflow, com detalhes.
- **Desenvolvedores** — como gerenciar esse workflow com Terraform, a API ou um assistente de IA.
- **Configurações** — duplicar, exportar e arquivar.
- **Proprietários** — as pessoas e equipes responsáveis pelo workflow.

**Configurações** e **Proprietários** ficam na seção **Avançado** do menu, junto com **Registros de auditoria** e **Excluir fluxo de trabalho**. **Avançado** e **Desenvolvedores** começam recolhidas, neste menu e em todos os outros, para que as páginas que você usa todo dia venham primeiro. Clique no nome de uma seção para mostrar as páginas dela. Ela se abre sozinha sempre que você está em uma delas.

## Monte o seu primeiro workflow

Todo workflow é montado do mesmo jeito:

:::steps
1. **Criar** — escolha um ponto de partida e depois dê um nome ao workflow. Veja [Criar um workflow](/docs/workflows/authoring).
2. **Escolher um gatilho** — manual, agendado, webhook, e-mail recebido ou um evento do OneUptime. Veja [Gatilhos](/docs/workflows/triggers).
3. **Adicionar componentes** — adicione ações ao canvas e ligue-as. Veja [Componentes](/docs/workflows/components).
4. **Testar** — clique em **Executar fluxo de trabalho** no **Construtor** e acompanhe a execução enquanto ela acontece. Funciona mesmo com o workflow ainda desligado: é uma **Execução de teste**.
5. **Ligar** — ative **Habilitado** no topo do **Construtor** quando estiver pronto. A partir daí, o gatilho dele o inicia.
:::

O exemplo abaixo segue esses passos para um workflow de verdade.

## Exemplo: enviar novos incidentes para um webhook

Este workflow envia um resumo em JSON de cada novo incidente para uma URL sua — um sistema de tickets, um data warehouse, qualquer coisa que aceite um webhook — e escreve o motivo no log da execução quando a requisição falha.

```mermaid title="O exemplo pronto"
flowchart TB
    trigger["Ao criar: Incidente"] -->|"Sucesso"| post["Chamada de API POST (JSON)"]
    post -->|"Erro"| log["Registro"]
    post -->|"Sucesso"| done["A execução termina"]
```

> [!TIP]
> O modelo **Forward new incidents to another system** monta este workflow para você, sem o bloco Log: sem nada em **Erro**, uma requisição que falha faz a execução falhar, e as **Etapas** da execução dizem por quê. Ele fica em **Incidentes** quando você cria um workflow.

:::steps
### Criar o workflow

Abra **Fluxos de trabalho** e clique em **Criar fluxo de trabalho**. Clique em **Começar do zero**, dê ao workflow o nome `Send new incidents to a webhook` e clique em **Criar fluxo de trabalho**.

O novo workflow abre no **Construtor**, desligado.

### Adicionar o gatilho

Clique no bloco tracejado **Escolha o que inicia este fluxo de trabalho** e depois em **Ao criar: Incidente**, em **Populares**, no painel **Adicionar gatilho**.

O gatilho ocupa o lugar do bloco tracejado. O ID que aparece nele, `incident-on-create-1`, é como os blocos seguintes se referem a ele.

### Escolher os campos do incidente

Clique no gatilho. **Campos a repassar** começa com o título: clique em **Adicionar campo**, marque a descrição e qualquer outro campo que a requisição deva levar, e clique em **Salvar**.

O gatilho repassa o novo incidente com esses campos. Um campo que você não seleciona chega vazio.

### Adicionar o bloco de API

Clique em **Adicionar componente** e depois em **Chamada de API POST (JSON)**, em **Populares**. Arraste do ponto **Sucesso** do gatilho até o ponto superior do novo bloco.

### Preencher a requisição

Clique no bloco de API, que mostra **Click to set up**. Coloque o seu endpoint em **URL**. Em **Corpo da Requisição**, escreva o JSON a enviar, usando **{ }** para inserir os campos do incidente onde precisar, e clique em **Salvar**.

```json title="Corpo da Requisição"
{
  "id": "{{local.components.incident-on-create-1.returnValues.model._id}}",
  "title": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}"
}
```

Cada referência `{{…}}` é substituída pelo valor do incidente quando o workflow roda. Veja [Variáveis](/docs/workflows/variables) para a sintaxe.

### Capturar as falhas

Clique em **Adicionar componente** e depois em **Registro**. Ligue a ele o ponto **Erro** do bloco de API e defina o **Valor** do bloco Log como `Could not send the incident: {{local.components.api-post-1.returnValues.error}}`.

Uma requisição que falha — uma URL inacessível ou uma resposta que não é 2xx — agora segue esse caminho, e o log da execução diz por quê.

### Testar

Clique em **Executar fluxo de trabalho** e escolha um incidente deste projeto em **Incidente**: os mais recentes são listados, e digitar o número dele ou parte do título encontra outro. Clique em **Executar fluxo de trabalho manualmente** e confirme com **Executar**. O workflow continua desligado, então esta é uma **Execução de teste**, e a requisição é enviada de verdade.

Um painel **Execução do Fluxo de Trabalho** se abre e acompanha a execução. Abra o passo **Chamada de API POST (JSON)** para ver o corpo que ele enviou e a resposta que recebeu.

### Ligar

Ative **Habilitado** no topo do **Construtor**.
:::

A partir de agora, cada novo incidente do projeto inicia uma execução, a não ser que seja privado. Você encontra todas nas [Execuções](/docs/workflows/runs-and-logs) do workflow.

> [!NOTE]
> A requisição sai do OneUptime. No OneUptime Cloud, a URL precisa ser acessível pela internet. Uma instalação self-hosted recusa endereços de rede privada, a menos que um administrador os permita — veja [Acesso de rede para fora](/docs/workflows/configuration#acesso-de-rede-para-fora).

## Como os workflows se encaixam no resto do OneUptime

- Os **monitores** detectam o problema. Os **incidentes** e os **alertas** o registram. Os **workflows** reagem a ele.
- Os **runbooks** são procedimentos de resposta que a sua equipe segue em um incidente, um alerta ou um evento de manutenção: passos manuais, aprovações e scripts, com pessoas envolvidas. Os workflows rodam sem supervisão. Use um [runbook](/docs/runbooks/index) quando uma pessoa precisa tomar decisões pelo caminho, e um workflow quando todos os passos são automáticos.
- As **conexões de workspace** ligam um projeto ao Slack e ao Microsoft Teams para canais de incidente e notificações. Os blocos de Slack e Microsoft Teams dos workflows também publicam por elas quando você escolhe um canal conectado e, caso contrário, por uma URL de webhook de entrada própria.

## Próximos passos

:::cards
- [Criar um workflow](/docs/workflows/authoring): Trabalhe com o canvas, os blocos e as configurações deles.
- [Variáveis](/docs/workflows/variables): Passe dados entre blocos e mantenha os segredos fora dos seus workflows.
- [Configuração e segurança](/docs/workflows/configuration): Permissões, limites e segurança antes de ir para produção.
:::
