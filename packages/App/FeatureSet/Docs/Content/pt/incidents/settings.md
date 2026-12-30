# Configurações e automação de incidentes

A configuração de incidentes fica em **Incidentes**, não em **Configurações do projeto**: os estados e as severidades, os modelos, os campos personalizados, as funções, as medições e a numeração, e as regras que agem sobre cada incidente novo. Esta página é a referência de cada uma dessas páginas, e do que é executado por conta própria no momento em que um incidente é declarado.

:::cards
- [Modelos de incidentes](#modelos-de-incidentes): Declare o mesmo tipo de incidente, preenchido, toda vez.
- [Campos personalizados](#campos-personalizados): Seus próprios campos em todo incidente, perguntados quando ele é declarado.
- [Medições](#medições): O tempo até confirmar, resolver ou mitigar, calculado para cada incidente.
- [Regras](#regras-executadas-quando-um-incidente-é-criado): Proprietários, rótulos, acionamentos e episódios, definidos automaticamente.
:::

## Onde ficam as configurações de incidentes

Abra **Incidentes** no menu **Produtos** da barra superior e expanda **Configurações** no fim do menu lateral dele. **Regras** e **Configurações** começam recolhidas, então expanda-as antes que as páginas abaixo apareçam. Tudo aqui é do projeto: modelos, funções, campos personalizados e regras pertencem a um projeto e se aplicam a todo incidente declarado nele, em rotas que começam com `/dashboard/{projectId}/incidents/settings/`.

| Página                          | O que você faz ali                                                                                 |
| ------------------------------- | -------------------------------------------------------------------------------------------------- |
| **Estados e gravidades** | Adicione, renomeie, recolora e reordene estados e gravidades de incidente, e escolha se incidentes declarados manualmente começam reconhecidos. |
| **Modelos e notas** | Gerencie modelos de incidente, modelos de nota, aprovação de notas públicas, notificações de assinantes e modelos e status de postmortem. |
| **Campos e fluxo de trabalho** | Configure campos personalizados, funções de incidente, medições, comportamento de alertas vinculados e associação a episódios. |
| **Numeração**                   | O texto antes dos números de incidente e de episódio, como `INC-` em `INC-42`, e o número que o próximo recebe. |
| **Retenção de dados**           | Por quanto tempo os incidentes resolvidos são mantidos antes de serem excluídos. Todos são mantidos até você escolher um período. |

O que o OneUptime AI faz por conta própria não é configurado aqui: ele tem uma seção própria, **Incidentes → IA**, em rotas que começam com `/dashboard/{projectId}/incidents/ai/`. A página **Configurações** dela ativa ou desativa a investigação de incidentes novos, a correção automática deles (desativada até você ativá-la) e os rascunhos de post-mortem, e cada um é salvo assim que você o altera; as regras de IA que restringem quais incidentes são investigados e corrigidos, e com quais repositórios de código e pull requests, as regras de post-mortem que escolhem quais incidentes resolvidos recebem um rascunho e quais modelos ele segue, e os limites opcionais sob os quais a IA trabalha, ficam recolhidos em **Mais configurações**, e nenhum se aplica até você defini-lo. **Insights** e **Atividade** ficam ao lado: o que a IA aprendeu com seus incidentes, e tudo o que ela fez. Veja [AI SRE](/docs/ai/ai-sre).

**Estado do incidente** e **Severidade do incidente** são tratados a fundo em [Estados e severidades de incidentes](/docs/incidents/states-and-severities) — o resto desta página começa em **Modelos de incidentes**. Os formulários que deixam pessoas de fora da sua equipe relatar incidentes são um produto próprio: veja [Formulários](/docs/forms/index). Ferramentas que abrem incidentes por conta própria, como o [Huntress](/docs/integrations/huntress), são configuradas como workflows.

Expanda **Regras** e você ganha mais nove páginas: **Regras de agrupamento**, **Regras de plantão**, **Regras de proprietário**, **Regras de runbook**, **Regras de privacidade**, **Regras de Rótulos**, **Regras de SLA**, **Regras de lembrete** e **Registros de auditoria**: quem criou, alterou ou excluiu qualquer uma destas regras, o que alterou e quando, incluindo as regras excluídas. As regras são tratadas mais abaixo.

## Modelos de incidentes

Um modelo de incidente é o esqueleto salvo de um incidente. Em vez de digitar de novo o mesmo título, a mesma lista de monitores e a mesma política de plantão toda vez que o cluster de pagamentos oscila, você o salva uma vez e declara a partir dele. No OneUptime Cloud, os modelos de incidentes requerem o plano **Growth** ou superior.

:::steps
1. Vá em **Incidentes → Configurações → Modelos e notas → Modelos de incidentes** (`/dashboard/{projectId}/incidents/settings/templates`). O cartão se chama **Modelos de incidentes**.
2. Clique em **Criar: Modelo de incidente**. Dê um nome ao modelo em **Informações do modelo** e depois preencha em **Detalhes do incidente** o incidente que ele declara: um **Título**, uma **Severidade do incidente** e uma **Descrição**.
3. Pressione **Próximo** para percorrer as etapas opcionais — os recursos que ele afeta, seus campos personalizados e suas políticas de plantão — preenchendo o que todo incidente desse tipo tem em comum.
4. Clique em **Criar: Modelo de incidente** na última etapa. A partir de agora, o modelo é oferecido por **Criar a partir de modelo** na lista de incidentes.
:::

A criação leva você por um assistente de quatro etapas, com mais duas etapas quando seu projeto tem campos personalizados de incidente. Só as duas primeiras pedem algo que você precisa responder: **Próximo** percorre as etapas opcionais depois delas, e **Criar: Modelo de incidente** fica na última etapa.

- **Informações do modelo** — **Nome do modelo** e **Descrição do modelo**. Eles nomeiam o próprio modelo; nunca aparecem no incidente.
- **Detalhes do incidente** — **Título**, **Descrição** (Markdown) e **Severidade do incidente**. Em **Mais campos**, cujo cabeçalho recolhido nomeia os três e mostra cada um que estiver definido:
  - **Estado Inicial do Incidente** — o estado em que os incidentes declarados a partir do modelo começam. Ele começa vazio, como no formulário de declaração, e suas opções são listadas na ordem dos estados. Deixado vazio, como diz o texto de exemplo, eles começam no estado inicial de costume: o estado de criação do projeto, aquele em que todo incidente novo começa. Um modelo salvo com um estado o mantém.
  - **Proprietários** — as pessoas e equipes proprietárias dos incidentes declarados a partir do modelo. **Adicionar proprietário** abre uma única lista de ambos, a mesma lista da página **Proprietários** de um incidente; cada escolha aparece como uma etiqueta que você pode remover. Um modelo existente os mostra em um cartão **Proprietários**.
  - **Rótulos** — os rótulos com que os incidentes declarados a partir do modelo começam.
- **Recursos afetados** — como no formulário de declaração: **Monitores**, depois **Alterar status do monitor para**, depois **Outros recursos afetados** para hosts, clusters e serviços, com **Limitar a estas páginas de status** em **Mais campos**. Um modelo sempre pergunta **Alterar status do monitor para**, haja monitores escolhidos ou não: isso também se aplica aos monitores escolhidos quando um incidente é declarado a partir do modelo, onde o formulário de declaração o mostra assim que o primeiro monitor é escolhido. O cartão **Recursos afetados** de um modelo existente pergunta do mesmo jeito, e mostra o status que o modelo escolhe, ou **Os monitores mantêm seu status.** quando ele não escolhe nenhum. **Limitar a estas páginas de status** limita os incidentes declarados a partir do modelo a algumas das páginas de status que listam seus monitores — um modelo `Region East outage` pode levar as páginas da unidade Leste. Um modelo existente mostra isso em um cartão **Escopo de páginas de status**, com **Editar escopo de páginas de status**. Veja [Uma página de status por público](/docs/status-pages/one-status-page-per-audience).
- **Campos personalizados** — só quando seu projeto tem campos personalizados de incidente: os valores com que os incidentes declarados a partir deste modelo começam. Todo campo é oferecido aqui, não só os que a etapa **Detalhes** pede, e nenhum é obrigatório. Um modelo existente tem um cartão **Campos personalizados** para alterá-los.
- **Campos personalizados na criação** — também só quando seu projeto tem campos personalizados de incidente: quais deles a etapa **Detalhes** pede quando um incidente é declarado a partir deste modelo, e quais precisam ser preenchidos. Um modelo existente tem um cartão **Campos personalizados na criação** para alterá-los. Veja [Campos personalizados na criação](#campos-personalizados-na-criação).
- **Plantão** — **Política de plantão**, as políticas a executar quando um incidente criado a partir deste modelo é declarado.

Algumas regras rápidas:

- A lista de modelos mostra só **Nome** e **Descrição**. As linhas não podem ser editadas nem excluídas pela lista — abra um modelo (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`) para alterá-lo.
- Quem pode editar um modelo pode alterar seus detalhes e seus recursos afetados, incluindo **Estado Inicial do Incidente** e **Alterar status do monitor para**: Proprietários do projeto, Administradores do projeto e Membros do projeto, Administradores de incidentes e Membros de incidentes, e uma função com **Edit Incident Template**.
- Os modelos aceitam importação e exportação em JSON, então você pode levar um de um projeto para outro.
- Sem modelos, a lista diz **Ainda não há modelos de incidente** com **Criar: Modelo de incidente** logo abaixo.
- Sem modelos também, **Criar a partir de modelo** na lista de incidentes abre uma caixa de diálogo **Nenhum modelo de incidente** que diz onde os modelos são criados, e seu botão **Create Template** abre **Incidentes → Configurações → Modelos e notas → Modelos de incidentes**.

### Como um modelo é aplicado

Há dois caminhos, e eles mesclam os dados do mesmo jeito.

```mermaid title="Duas formas de um modelo chegar a um incidente"
flowchart TB
    template["Modelo de incidente"] --> dashboard["Painel: Criar a partir de modelo"]
    template --> server["Servidor: um formulário ou uma etapa de workflow"]
    dashboard --> prefill["Preenche o formulário de declaração"]
    server --> merge["Preenche o que a requisição deixou de fora"]
    prefill --> incident["Novo incidente"]
    merge --> incident
```

- **No painel** — o botão **Criar a partir de modelo** na lista de incidentes abre um seletor **Selecionar Modelo de Incidente**, e a página de declaração lê o modelo do parâmetro de consulta `incidentTemplateId` e depois preenche o formulário com o modelo, mais suas equipes proprietárias e seus usuários proprietários. Sua etapa **Detalhes** segue os [campos personalizados na criação](#campos-personalizados-na-criação) do modelo. Os proprietários viram proprietários do incidente sem ser notificados, antes de os canais do Slack e do Microsoft Teams do incidente serem criados, então uma regra de notificação que pergunta quem é o proprietário do incidente os encontra, e uma que convida os proprietários do incidente para um canal novo também os convida.
- **No servidor** — um [formulário](/docs/forms/on-submit#o-modelo-de-incidente) que tem um **Modelo de incidente**, e a etapa **Criar: Incidente (um registro)** de um workflow com uma configuração **Modelo de incidente** escolhida, declaram o incidente a partir do modelo no servidor. A etapa lê o modelo como Administrador do projeto no projeto do workflow, então um modelo de outro projeto, ou um que foi excluído, é recusado, e em um plano que não inclui modelos de incidente a etapa é recusada com o plano de que precisa. Os proprietários do modelo viram proprietários do incidente, como no painel. Veja [Declarar um incidente a partir de um modelo](/docs/workflows/components#declarar-um-incidente-a-partir-de-um-modelo).

Um incidente declarado no servidor registra o modelo em `createdIncidentTemplateId`. Só o OneUptime define essa coluna, para um formulário ou uma etapa de workflow que nomeia um modelo: uma chave de API ou um usuário conectado não pode, e uma requisição que envia `createdIncidentTemplateId` é recusada. Para declarar a partir de um modelo pela API, leia-o em `/api/incident-templates` e envie os valores dele na requisição.

> [!IMPORTANT]
> O importante é a regra de mesclagem: **um modelo só preenche um campo que você deixou indefinido**. Título, descrição, severidade do incidente, estado inicial do incidente, o status de monitor por trás de **Alterar status do monitor para**, monitores, hosts, clusters Kubernetes, hosts Docker, hosts Podman, serviços, políticas de plantão, rótulos e páginas de status só são copiados do modelo quando quem chamou ou o formulário não forneceu nada. O que você define explicitamente sempre vence, inclusive um estado: um incidente que nomeia seu estado começa nele e ainda pega todo o resto do modelo, como no painel. Os valores dos campos personalizados são mesclados campo a campo: o modelo preenche os campos com os quais o incidente foi declarado sem valor, e um valor que você define — `0`, `false` e `null` incluídos — vence o do modelo.

### Campos personalizados na criação

As configurações do projeto decidem o que a etapa **Detalhes** pergunta quando um incidente é declarado: **Mostrar na criação** pede um campo, e **Obrigatório na criação** o torna obrigatório. Um modelo pode mudar as duas coisas para os incidentes declarados a partir dele. Seu cartão **Campos personalizados na criação** — e a etapa do assistente com o mesmo nome — lista cada campo personalizado de incidente na **Ordem** dele, com uma configuração cada:

| Configuração      | Quando um incidente é declarado a partir deste modelo                                                                               |
| ----------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| **Padrão**        | O campo segue seus próprios **Mostrar na criação** e **Obrigatório na criação**. A opção diz qual, como **Padrão (Obrigatório)**.  |
| **Obrigatório**   | A etapa **Detalhes** pede o campo, e ele precisa ser preenchido. Um campo sim/não precisa estar ativado.                            |
| **Opcional**      | A etapa pede o campo, e ele pode ficar vazio — mesmo quando o projeto o exige.                                                      |
| **Oculto**        | A etapa não pede o campo, mesmo quando o projeto o mostra ou o exige. O valor do próprio modelo para ele ainda é aplicado.          |

No cartão, um campo que o modelo define como **Obrigatório**, **Opcional** ou **Oculto** também mostra, abaixo do tipo, o que o projeto faz com ele: **Padrão do projeto: Obrigatório**, **Padrão do projeto: Opcional** ou **Padrão do projeto: Não exibido**. Todos que podem ver o modelo veem isso.

Use isso quando os incidentes de um modelo precisarem de uma resposta que outros não precisam — um nível de cliente em um modelo `Customer data exposure`, por exemplo — ou para tirar de um modelo em que não cabe uma pergunta que o projeto faz em todo lugar.

- **Indexadas pela variável de modelo.** Cada configuração é guardada sob a **Variável de modelo** do campo, que nunca muda, então renomear um campo mantém a configuração dele. Um campo excluído e recriado com o mesmo nome recupera sua configuração — ao contrário das perguntas de um formulário, que nomeiam um campo pelo ID, de modo que um campo excluído e recriado não é perguntado até ser adicionado de novo.
- **Editar e Salvar as leem de novo.** **Editar** no cartão lê de novo os campos e as configurações do modelo, com um indicador de carregamento na caixa de diálogo enquanto isso, e **Salvar** as lê mais uma vez e grava só os campos que você mudou nela. Assim, uma mudança que outro administrador fez nesse meio-tempo em outros campos é mantida — inclusive uma configuração dada a um campo criado enquanto sua caixa de diálogo estava aberta — e uma mudança que você fez em um campo excluído nesse meio-tempo não é gravada. O cartão então lista os campos como eles estão. Se eles não puderem ser lidos quando você pressionar **Editar**, a caixa de diálogo diz por quê e oferece **Tentar novamente** em vez de **Salvar**; quando você pressiona **Salvar**, ela diz por quê, não salva nada e mantém suas escolhas.
- **Só o painel as aplica.** Como **Obrigatório na criação**, as configurações moldam o formulário **Declarar incidente** e nada mais. Incidentes declarados pela API, por um workflow, por um monitor, pelo Slack, pelo Microsoft Teams ou pela IA não estão sujeitos a elas, e os [formulários](/docs/forms/building) fazem as próprias perguntas. Veja [Obrigatório na criação só é verificado pelo painel](#obrigatório-na-criação-só-é-verificado-pelo-painel).
- **Um campo copiado de um campo personalizado de monitor** continua não sendo perguntado depois que o incidente tem um monitor, diga o que disser o modelo.
- **Quem pode editar modelos de incidente pode alterá-las** — Membros do projeto e Membros de incidentes incluídos — mesmo para um campo que um Administrador do projeto tornou **Obrigatório na criação** para o projeto inteiro. As configurações do projeto inteiro em si exigem um Proprietário do projeto, um Administrador do projeto ou a permissão **Edit Incident Custom Field**.
- **Elas viajam com o modelo.** A exportação JSON de um modelo as inclui, e no projeto para onde você o importa elas se aplicam aos campos com a mesma **Variável de modelo**.

Pela API, elas são os `customFieldSettings` do modelo: um objeto indexado pela **Variável de modelo** de cada campo, com `Required`, `Optional`, `Hidden` ou `Default` para cada campo.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Um campo que não está listado segue suas próprias configurações, como com `Default`. Uma requisição é recusada com um erro `400` quando uma chave não é uma **Variável de modelo** válida — letras minúsculas, dígitos e sublinhados — ou um valor não é um dos quatro. Uma chave que não corresponde a nenhum campo é mantida, e ignorada.

## Modelos de notas

Os modelos de notas dão aos respondedores texto pronto para as atualizações do incidente, para que uma atualização da página de status às 3 da manhã não seja escrita do zero por alguém meio dormindo. No OneUptime Cloud, os modelos de notas requerem o plano **Growth** ou superior.

:::steps
1. Vá em **Incidentes → Configurações → Modelos e notas → Modelos de notas** (`/dashboard/{projectId}/incidents/settings/note-templates`). O cartão se chama **Modelos de nota pública ou privada para incidentes** — uma única biblioteca atende aos dois tipos de nota.
2. Clique em **Criar: Modelo de nota de incidente** e preencha sua única página: **Nome do modelo** e **Descrição do modelo**, ambos obrigatórios, e depois a própria **Nota**, em Markdown, obrigatória: o texto com que uma nota começa quando o modelo é escolhido.
3. Salve-o. O modelo é oferecido por **Modelos** nas duas páginas de notas, e por **Selecionar Modelo de Nota** nas caixas de diálogo **Confirmar incidente** e **Resolver incidente**.
:::

Como nos modelos de incidente, as linhas são criadas e visualizadas em vez de editadas na lista; abra um modelo para alterá-lo.

**Variáveis.** Um modelo de nota pode trazer variáveis que são preenchidas com os valores do incidente quando o modelo é escolhido, para que o autor veja — e ainda possa mudar — o texto pronto antes de publicá-lo:

| Variável                            | Preenchida com                                                     |
| ----------------------------------- | ------------------------------------------------------------------ |
| `{{incident.title}}`                | O título do incidente.                                             |
| `{{incident.number}}`               | O número dele, por exemplo `INC-42` ou `#42`.                      |
| `{{incident.severity}}`             | A severidade dele.                                                 |
| `{{incident.state}}`                | O estado atual dele.                                               |
| `{{incident.startedAt}}`            | Quando ele foi declarado, no fuso horário do autor, com o fuso indicado. |
| `{{incident.labels}}`               | Os rótulos dele, separados por vírgulas.                           |
| `{{incident.affectedStatusPages}}`  | As páginas de status em que ele aparece e que ele notifica, que o autor pode ver. |
| `{{incident.customFields.<key>}}`   | O valor de um campo personalizado, pela **Variável de modelo** do campo, que o editor **Nota** lista em **Variáveis de modelo** pelo nome do campo. |

Os campos personalizados eram escritos antes como `{{customFields.<key>}}`; os modelos que ainda usam isso são preenchidos do mesmo jeito. Uma variável sem valor, ou que não está na lista, fica exatamente como escrita, para o autor preencher. Os valores são inseridos como texto: o título de um incidente não pode virar uma imagem, HTML ou um link cujo texto esconde para onde ele vai na nota publicada, embora um endereço dentro dele continue aparecendo como link para esse endereço. Um campo personalizado **Texto formatado (Markdown)** é inserido como o Markdown que ele é.

> [!IMPORTANT]
> As variáveis de campos personalizados, de rótulos e de páginas de status preenchem os próprios registros da sua equipe, todo campo personalizado, esteja ele marcado com **Incluir nas notificações aos assinantes** ou não, e uma única biblioteca atende também às notas públicas, que são mostradas nas páginas de status do incidente e enviadas por e-mail aos assinantes delas. Leia o texto preenchido antes de publicar uma nota pública.

**Inserir uma variável.** Você nunca precisa digitar o nome de uma variável. O editor **Nota** oferece as variáveis de três formas, e cada uma insere a variável onde o cursor está:

- **Variáveis de modelo**, recolhido abaixo do editor: abra-o para ver cada variável com aquilo com que ela é preenchida — os campos personalizados de incidente do projeto, pelo nome — e clique em uma.
- **Inserir variável**, no fim da barra de ferramentas do editor: a mesma lista, com uma caixa de busca.
- Digitar `{{` na nota abre a lista abaixo do cursor. Continue digitando para filtrá-la, escolha com as setas e pressione Enter ou Tab para inserir a variável; Esc fecha a lista.

A mesma lista, o mesmo botão e o mesmo `{{` vêm com os outros modelos que têm variáveis: os lembretes de nota de uma regra de SLA, o título e a descrição do episódio de uma regra de agrupamento de incidentes ou de alertas, a descrição de incidente e de alerta e as notas de remediação de uma regra de monitor, os modelos de uma regra de taxa de consumo de SLO e os modelos personalizados de notificação aos assinantes de uma página de status.

Os modelos de notas aparecem onde você realmente precisa deles: as caixas de diálogo de confirmação **Confirmar incidente** e **Resolver incidente** oferecem **Selecionar Modelo de Nota** acima do campo **Nota pública**, recolhido em **Adicionar uma nota pública**. Veja [Notas, responsáveis e feed de incidentes](/docs/incidents/notes-owners-and-feed) para a diferença entre notas públicas e privadas.

## Aprovação de notas públicas

**Aprovação de notas públicas** faz com que as notas públicas de incidentes e de episódios de incidente sejam aprovadas antes de serem publicadas, para as atualizações que precisam de um segundo par de olhos antes que os clientes as leiam. Ela fica desativada em todo projeto até você ativá-la.

:::steps
1. Vá em **Incidentes → Configurações → Modelos e notas → Aprovação de notas públicas** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. Em **Quem aprova**, clique em **Adicionar: Etapa de aprovação** e escolha os **Aprovadores** da etapa: pessoas, equipes ou ambos, qualquer um dos quais pode aprovar uma nota para a etapa. Um **Nome**, como Jurídico, é opcional: as notas que aguardam a etapa o mostram.
3. Ative **Exigir aprovação antes de publicar notas públicas**. A partir daí, uma nota pública nova, assim como a edição de uma publicada, aguarda até ser aprovada.
:::

A maioria dos projetos precisa de uma etapa. Adicione outra quando uma nota precisar de uma segunda aprovação, por exemplo da sua equipe jurídica depois do seu responsável pelo suporte. As etapas são aprovadas na ordem da lista, que você reordena arrastando, e uma nota é publicada quando a última a aprova.

- **Toda etapa nomeia alguém.** Uma etapa precisa de pelo menos uma pessoa ou equipe, e a aprovação não pode ser ativada até que uma etapa nomeie alguém.
- **A última etapa fica enquanto a aprovação estiver ativada.** Para excluí-la, desative antes a aprovação ou adicione outra etapa.
- **As mudanças valem na hora.** Quem pode aprovar é lido quando alguém decide, e as notas que já aguardam seguem suas mudanças. Quando você adiciona, exclui ou reordena etapas, ou muda quem uma etapa nomeia, quem agora pode aprovar uma nota que aguarda e ainda não foi consultado sobre ela é consultado pelas suas configurações de notificação, assim como quem entra em uma equipe que a etapa aguardada por uma nota nomeia. Ninguém é consultado duas vezes sobre a mesma etapa de uma nota. Quem sai da etapa, ou da equipe dela, não pode mais decidir sobre a nota, e a mensagem dessa pessoa sobre ela no Slack, Microsoft Teams ou Mattermost diz isso. Uma nota mantém as aprovações que tem.
- **Ninguém aprova a própria nota, nem duas etapas de uma mesma nota.** Quem enviou uma nota para aprovação não pode aprová-la nem rejeitá-la, e quem aprovou uma das etapas dela não pode aprovar outra.
- **Configuração antes da integração dos aprovadores.** Atribua a etapa a uma equipe dedicada (com permissão para ler incidentes e notas públicas): deixe-a vazia para reter todas as notas públicas até que os aprovadores entrem, ou adicione pelo menos dois aprovadores temporários de reserva e remova-os quando os aprovadores permanentes forem integrados. Sempre que uma etapa ainda não tiver membros ativos do projeto (uma equipe vazia, convites pendentes ou ex-membros), ela recebe o selo **Nenhum aprovador ativo ainda**, e o botão de alternância, o editor e as notas aguardando avisam que as notas ficarão em espera até que alguém entre.

Só os Proprietários do projeto e os Administradores do projeto podem mudar essas configurações, e todos que leem as notas veem quem as aprova. **Manutenção programada → Configurações → Aprovação de notas públicas** é a mesma página para eventos de manutenção, com interruptor e etapas próprios. O que uma nota faz enquanto aguarda, e como quem aprova decide, está em [Aprovação de notas públicas](/docs/incidents/notes-owners-and-feed#aprovação-de-notas-públicas).

## Notificações aos assinantes

Quando alguém declara um incidente, **Notificar assinantes da página de status** começa marcada, então os assinantes da página de status ficam sabendo do incidente, a menos que quem o declara desmarque a caixa. Se a sua equipe trabalha em um incidente antes que alguém de fora fique sabendo, faça a caixa começar desmarcada: vá em **Incidentes → Configurações → Modelos e notas → Notificações aos assinantes** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`) e desative **Notificar assinantes da página de status por padrão**. Ele fica ativado em todos os projetos até você desativá-lo e é salvo assim que você o altera. Só Proprietários do projeto e Administradores do projeto podem alterá-lo; para todos os outros, o interruptor fica bloqueado e diz qual permissão é necessária.

Enquanto ele está desativado, a caixa começa desmarcada em **Declarar novo incidente**, seja o incidente declarado pela lista de incidentes, por um modelo, por um alerta ou por um monitor, e a descrição dela diz que ela fica desmarcada por padrão neste projeto. Os assinantes só são avisados se quem declara marcar a caixa. No resumo, antes do envio, o **Não** dela tem **Mudar para Sim** ao lado, que marca a caixa sem voltar a **Recursos afetados**. Isso não é oferecido para um incidente privado, que nenhuma página de status mostra. O interruptor muda só como a caixa começa: o incidente registra como a caixa foi deixada, e um incidente declarado sem notificação continua silencioso, como [Declarar um incidente](/docs/incidents/declaring-incidents) descreve.

Os formulários de incidente do Slack e do Microsoft Teams também perguntam: a caixa deles começa como o interruptor diz, o incidente é declarado como ela é deixada, e a mensagem que o confirma diz se os assinantes da página de status serão notificados, nomeando as páginas de status, ou por que não. Um incidente declarado pedindo ao OneUptime AI segue o interruptor: ali nada pergunta sobre os assinantes, então, enquanto o interruptor estiver desativado, ele é declarado sem notificá-los, e você pode avisá-los depois com uma nota pública. Incidentes criados de qualquer outra forma — por monitores, ou pela API, pelo Terraform ou por fluxos de trabalho — mantêm o próprio `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, que notifica os assinantes a menos que seja `false`. Pela API, o interruptor é o campo `notifyStatusPageSubscribersOfNewIncidentsByDefault` do projeto.

## Modelos de post-mortem

Um modelo de post-mortem é o esqueleto do relatório que você produz depois de um incidente — seus títulos, suas provocações, suas perguntas de sempre — para que toda revisão do projeto siga a mesma forma. No OneUptime Cloud, os modelos de post-mortem requerem o plano **Growth** ou superior.

:::steps
1. Vá em **Incidentes → Configurações → Modelos e notas → Modelos de post-mortem** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). O cartão se chama **Modelos de post-mortem**.
2. Clique em **Criar: Modelo de análise pós-incidente** e preencha sua única página: **Nome do modelo** e **Descrição do modelo**, ambos obrigatórios, e depois **Modelo de análise pós-incidente**, o próprio corpo, em Markdown, obrigatório.
3. Salve-o. A página **Post-mortem** de cada incidente agora oferece **Aplicar modelo**: no menu **⋯** do cartão **Post-mortem**, e em **Começar com**, abaixo do post-mortem, enquanto ele estiver vazio.
:::

Você aplica um a partir do incidente, não das configurações. Abra um incidente, escolha **Post-mortem** no menu lateral dele (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`), e use **Aplicar modelo**. Isso abre uma caixa de diálogo **Aplicar modelo de post-mortem** com uma lista suspensa **Selecionar Modelo**; um post-mortem vazio recebe na hora o modelo que você escolher, para todos que o escrevem, e você o altera como faria com suas próprias palavras. Um já escrito pergunta antes, com **Substituir o post-mortem?**, e guarda o que dizia no histórico de versões, para que você possa restaurá-lo. Os episódios de incidente também têm uma página **Post-mortem** e usam a mesma biblioteca de modelos: lá, o modelo abre na caixa de diálogo **Editar post-mortem**, para você alterar antes de salvar. **Aplicar modelo** só aparece quando o projeto tem um modelo de post-mortem; se houver só um, ele já vem escolhido. Um modelo muda só o que o post-mortem diz, então se ele está na página de status, quando foi publicado e seus anexos continuam como estavam.

## Status de post-mortem

O post-mortem de cada incidente está em um dos status de post-mortem do projeto, então **Incidentes → Post-mortems** pode mostrar quais post-mortems ainda estão pendentes. Edite-os em **Incidentes → Configurações → Modelos e notas → Status de post-mortem** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`): um projeto novo tem **Não iniciado**, **Rascunho**, **Concluído** e **Não necessário**, e você adiciona os seus, como **Em revisão**, com **Criar: Status do post-mortem**. No OneUptime Cloud, adicionar ou alterar um status requer o plano **Growth** ou superior.

**Não iniciado**, **Rascunho** e **Concluído** são integrados: o OneUptime move os post-mortems para eles conforme são escritos e publicados, então podem ser renomeados, mas não excluídos nem arquivados. A posição de um status define se um post-mortem nele ainda está pendente, mostrado em **Conta como**. Veja [Post-mortems](/docs/incidents/postmortems#acompanhar-em-que-ponto-está-cada-post-mortem).

## Campos personalizados

Os campos personalizados deixam você levar seus próprios metadados em todo incidente — o nome de um serviço interno, a referência de um ticket de mudança, um nível de cliente — e fazer as mesmas perguntas toda vez que um incidente é declarado, como o impacto dele e quando se espera resolvê-lo. No OneUptime Cloud, os campos personalizados requerem o plano **Growth** ou superior.

:::steps
1. Vá em **Incidentes → Configurações → Campos e fluxo de trabalho → Campos personalizados** (`/dashboard/{projectId}/incidents/settings/custom-fields`). A página se chama **Campos personalizados do incidente** e lista os campos na **Ordem** deles, cada um só com seu **Nome do campo** e seu **Tipo do campo**.
2. Clique em **Criar: Campo personalizado de incidente** e preencha o **Nome do campo**, a **Descrição do campo** e o **Tipo do campo** — e, para um tipo lista suspensa, as opções dele, logo abaixo do tipo.
3. Para perguntar o campo sempre que um incidente for declarado, abra **Mais campos** e ative **Mostrar na criação**, e **Obrigatório na criação** se ele precisar ser respondido.
4. Salve-o e depois arraste a linha pela alça até onde o campo deve ser listado. **Editar** na linha de um campo abre o resto das configurações dele.
:::

Criar um campo pede seu **Nome do campo**, sua **Descrição do campo** e seu **Tipo do campo** em uma única página — e, para um tipo lista suspensa, as opções dele, logo abaixo do tipo. Os valores de um campo novo são digitados. Todo o resto fica em **Mais campos**, que começa recolhido quer você crie um campo, quer o edite; recolhido, o cabeçalho dele nomeia o que há dentro e mostra o que está definido. Para criar um campo que copie seu valor de um campo personalizado de monitor, abra o menu **Mais** (**⋯**) ao lado de **Criar: Campo personalizado de incidente** e escolha **Criar campo personalizado mapeado** — veja [Campos copiados de um monitor](#campos-copiados-de-um-monitor).

Cada definição tem:

- **Nome do campo** — obrigatório, com pelo menos dois caracteres. O texto de exemplo sugere um nome em formato de identificador, como `internal-service`.
- **Descrição do campo** — opcional.
- **Tipo do campo** — obrigatório. Escolhe como os dados são informados; os tipos são listados abaixo. Os tipos lista suspensa também precisam das suas opções.
- **Opções do menu suspenso** — os valores que aparecem na lista suspensa, cada um com uma cor opcional: o pequeno botão ao lado de uma opção mostra a cor dela e abre as mesmas cores com nome de todo outro campo de cor, com **Sem cor** primeiro e **Cor personalizada** para um código exato. Arraste uma opção pela alça no começo da linha dela para mudar onde ela é listada. As opções podem ser adicionadas, renomeadas e retiradas depois que os incidentes já têm valores; veja [Alterar as opções de uma lista suspensa](#alterar-as-opções-de-uma-lista-suspensa).
- **Ordem** — onde o campo aparece entre os campos personalizados do incidente: na página **Campos personalizados** do incidente, na etapa **Detalhes** e nas mensagens aos assinantes. Não há número para digitar: arraste um campo pela alça no começo da linha dele para subi-lo ou descê-lo, e um campo novo é adicionado no fim. O arrasto fica desativado enquanto um filtro ou uma busca restringe a lista.
- **Mostrar na criação** — em **Mais campos**. Pede o campo na etapa **Detalhes** quando um incidente é declarado pelo painel (veja [Declarar um incidente](/docs/incidents/declaring-incidents)). Um modelo de incidente pode dar a qualquer campo um valor inicial, mostrado na criação ou não, e pode pedir um campo ou deixá-lo de fora para os incidentes declarados a partir dele — veja [Campos personalizados na criação](#campos-personalizados-na-criação). Os [formulários](/docs/forms/building#campos-personalizados) não o seguem: um formulário pergunta só os campos adicionados a ele.
- **Obrigatório na criação** — em **Mais campos**, oferecido assim que **Mostrar na criação** está ativado. A etapa **Detalhes** não deixa você declarar o incidente até o campo ser preenchido, e um campo **Booleano** precisa estar ativado. O painel é o único lugar em que isso é verificado; veja [Obrigatório na criação só é verificado pelo painel](#obrigatório-na-criação-só-é-verificado-pelo-painel).
- **Incluir nas notificações aos assinantes** — em **Mais campos**. Envia o campo e o valor dele aos assinantes da página de status com as mensagens do incidente: o e-mail, as mensagens do Slack e do Microsoft Teams e os webhooks padrão, mas não o SMS. Os assinantes geralmente são de fora da sua equipe, então só ative isso para campos que podem ser compartilhados com segurança. Veja [Assinantes e comunicados](/docs/status-pages/subscribers#incidentes).
- **Variável de modelo** — a chave pela qual um modelo chega ao campo, `{{incident.customFields.<key>}}`, nos modelos de notas e nos modelos personalizados de notificação aos assinantes. Ela é formada a partir do nome do campo quando o campo é criado — letras minúsculas, dígitos e sublinhados, então `Expected Resolution` vira `expected_resolution`, com `_2`, `_3` e assim por diante acrescentados quando outro campo já tem a chave — e não muda quando o campo é renomeado. Ninguém a define manualmente: a API ignora um valor enviado para ela. Os modelos escritos com o antigo `{{customFields.<key>}}` continuam funcionando. Você nunca precisa procurá-la: os editores que a inserem — a **Nota** de um modelo de nota e os modelos personalizados de notificação aos assinantes de uma página de status para eventos de incidente — listam a variável de cada campo em **Variáveis de modelo**, pelo nome do campo. O formulário **Editar** de um campo também a mostra, somente leitura, no fim de **Mais campos**, com um botão que a copia.

**Ordem**, **Mostrar na criação**, **Obrigatório na criação**, **Incluir nas notificações aos assinantes** e **Variável de modelo** só existem nos campos personalizados de incidente. Os campos personalizados de monitores, alertas, eventos de manutenção e dos demais recursos não os têm.

As definições ficam em um modelo próprio; os valores ficam no próprio incidente, na coluna `customFields`. Em um incidente específico, você os preenche em **Campos personalizados** no menu lateral do incidente (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), onde os campos são listados na **Ordem** deles. Os modelos de incidente guardam valores para os mesmos campos nos seus próprios `customFields`.

**Uma lacuna que vale conhecer.** As definições de campos personalizados de incidente são a única parte da família de incidentes sem gatilhos de workflow — veja a seção de workflows abaixo.

### Tipos de campo

| Tipo do campo                              | Informado como                                        | Bom para                                           |
| ------------------------------------------ | ----------------------------------------------------- | -------------------------------------------------- |
| **Texto**                                  | Uma linha de texto                                    | A referência de um ticket de mudança, o nome de um serviço interno |
| **Número**                                 | Um número                                             | Duração estimada em minutos, usuários afetados     |
| **Booleano**                               | Um interruptor sim/não                                | Uma confirmação, «voltado ao cliente»              |
| **Lista suspensa (seleção única)**         | Uma opção de uma lista                                | Impacto, região                                    |
| **Lista suspensa (seleção múltipla)**      | Várias opções de uma lista                            | Sistemas afetados                                  |
| **Data**                                   | Uma data                                              | Uma data de renovação de contrato                  |
| **Data e hora**                            | Uma data e uma hora do dia                            | Resolução prevista                                 |
| **Texto longo**                            | Várias linhas de texto simples                        | Usuários ou sistemas afetados, informações adicionais |
| **Texto formatado (Markdown)**             | Texto formatado, no editor Markdown com seu modo visual | Uma solução alternativa com links e listas       |
| **Arquivo** | Um arquivo, solto no campo ou escolhido | Uma solicitação de mudança assinada, uma captura de tela |
| **Vários arquivos** | Até 10 arquivos | Capturas de tela, logs e capturas de pacotes |

**Texto longo** e **Texto formatado (Markdown)** estão disponíveis para os campos personalizados de todo recurso, não só de incidentes. Um valor de texto formatado é guardado como o Markdown em que foi escrito. Não há tipo de botões de opção nem de grupo de caixas de seleção: use uma **Lista suspensa (seleção única)**, uma **Lista suspensa (seleção múltipla)** ou um **Booleano**.

### Campos de arquivo

Um campo **Arquivo** guarda um arquivo e um campo **Vários arquivos**, até 10. Na página **Campos personalizados** do incidente, solte arquivos no campo ou clique nele para escolhê-los: **Substituir** troca o arquivo de um campo **Arquivo**, e **Remover** tira um arquivo. A página lista cada arquivo com nome e tamanho, e um clique nele faz o download. Os campos personalizados de todos os outros recursos aceitam arquivos do mesmo jeito.

| O quê | Limite |
| --- | --- |
| Um arquivo | 10 MB |
| Um campo **Vários arquivos** | 10 arquivos, 50 MB no total |
| Tipos de arquivo | Arquivos PDF, Word, RTF, Excel, PowerPoint e OpenDocument, imagens (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF e HEIC), texto simples, arquivos Markdown, CSV e JSON, arquivos ZIP e capturas de pacotes |

- **Verificado pelo que contém.** Um arquivo precisa conter o que seu tipo diz, então uma página web renomeada para `report.pdf` é recusada. Imagens SVG não são aceitas, porque podem conter scripts.
- **Só arquivos do seu projeto.** Um campo só aceita arquivos enviados no próprio projeto do incidente.
- **Baixado, nunca aberto na página.** Só quem pode ver o incidente e seus campos personalizados pode baixar seus arquivos.
- **Nomeado, não vinculado, em todo o resto.** A lista de incidentes e sua exportação CSV, o feed, os modelos de nota e as mensagens aos assinantes mostram um campo de arquivo pelos nomes dos seus arquivos. O filtro da lista pergunta se o campo **Tem arquivos** ou está **Sem arquivos**. O Slack e o Microsoft Teams deixam os campos de arquivo de fora dos campos personalizados que permitem editar: adicione os arquivos no OneUptime.
- **Excluídos assim que nada mais os guarda.** Um arquivo removido ou substituído, e os arquivos de um incidente excluído, são excluídos, a menos que outra coisa, como outro incidente ou um modelo, ainda os guarde.
- **Pela API e pelo Terraform.** Envie o arquivo com `POST /api/file` no projeto do incidente, mandando seu `name`, seu `fileType` e os bytes em base64 em `file`, e depois defina o campo com o `_id` devolvido. O campo é lido de volta como os arquivos que guarda, cada um com seu `fileId`, `name`, `fileType` e `size`. No Terraform, escreva cada arquivo como `{ fileId = oneuptime_file.contract.id }`, para que o plano bata com o que o campo devolve.

### Obrigatório na criação só é verificado pelo painel

**Obrigatório na criação** segura o formulário **Declarar incidente**, e nada mais. Incidentes que um monitor, a API, o Slack, o Microsoft Teams ou a IA abrem não podem preencher um formulário, então são criados com o campo vazio. Depois que um incidente existe, todo campo continua opcional na página **Campos personalizados** dele, então um respondedor que corrige um valor no meio de uma interrupção nunca é obrigado a preencher todos os outros. Encare isso como um lembrete para quem declara incidentes, não como a promessa de que todo incidente tem um valor.

Os [campos personalizados na criação](#campos-personalizados-na-criação) de um modelo são iguais: eles moldam o formulário **Declarar incidente** e nada mais. Os [formulários](/docs/forms/building#perguntas-obrigatórias) são a exceção, porque o servidor verifica as perguntas **Obrigatório** de um formulário quando ele é enviado.

### Campos copiados de um monitor

Um campo personalizado pode pegar seu valor de um campo personalizado dos monitores do incidente, em vez de ser digitado — uma região ou um nível de cliente que seus monitores já registram, por exemplo. Para criar um, abra o menu **Mais** (**⋯**) ao lado de **Criar: Campo personalizado de incidente** e escolha **Criar campo personalizado mapeado**. Ele pede três coisas:

- **Campo do monitor** — o campo personalizado de monitor a copiar. Todos são oferecidos, cada um com o tipo abaixo do nome. O novo campo recebe esse tipo, e as opções de uma lista suspensa, para que os dois sempre combinem.
- **Nome do campo** — começa com o nome do campo do monitor, até você digitar outro.
- **Descrição do campo** — opcional.

O valor é preenchido quando um incidente é criado com um monitor, e mantido atualizado quando o valor do monitor muda. Quando os monitores de um incidente têm valores diferentes, um campo de valor único fica como está e um campo de seleção múltipla recebe todos. Copiar nunca apaga um valor: um incidente sem monitor mantém o que foi digitado nele, e apagar o valor do monitor não mexe nas cópias. A etapa **Detalhes** não pergunta um campo copiado depois que o incidente tem um monitor.

Para copiar de um monitor o valor de um campo existente, mudar qual campo de monitor ele copia, ou voltar a digitá-lo, abra **Editar** na linha do campo e use **Obter o valor de** em **Mais campos**. Os campos personalizados de alertas e de manutenções programadas podem copiar dos seus monitores do mesmo jeito.

### Valores de campos personalizados pela API

Em `POST /api/incident` e nas atualizações de um incidente, `customFields` é um objeto indexado pelo **Nome do campo** de cada campo:

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

Uma atualização substitui os valores de todos os campos personalizados do incidente: cada campo que ela omite perde o valor, e um arquivo que só esse campo continha é excluído com ele. Para alterar um campo e manter os outros, leia os `customFields` do incidente, altere neles o seu campo e envie todos.

Quando um usuário ou uma chave de API cria ou atualiza um incidente, cada valor que a requisição define ou muda precisa caber no seu campo, senão a requisição é recusada com um erro `400` que nomeia o campo e o valor enviado:

| Tipo do campo                                                      | Aceita                                                         |
| ------------------------------------------------------------------ | -------------------------------------------------------------- |
| **Texto**, **Texto longo**, **Texto formatado (Markdown)**         | Texto. Um número, `true` ou `false` é guardado como enviado.   |
| **Número**                                                         | Um número, ou um texto que seja um, como `"42"`.               |
| **Booleano**                                                       | `true` ou `false`, ou o texto `"true"` ou `"false"`.           |
| **Data**, **Data e hora**                                          | Uma data, de preferência como texto ISO 8601.                  |
| **Lista suspensa (seleção única)**                                 | Uma das opções dele.                                           |
| **Lista suspensa (seleção múltipla)**                              | Uma lista das opções dele, ou uma única opção sozinha.         |
| **Arquivo** | O id de um arquivo, ou `{ "fileId": "<id>" }`, de um arquivo enviado no projeto do incidente. |
| **Vários arquivos** | Uma lista deles, até 10, ou um só. |

Para uma **Lista suspensa (seleção múltipla)**, a recusa nomeia as primeiras 10 entradas que não estão entre as opções dela, e depois quantas mais existem.

O que não é verificado, para que as integrações existentes continuem funcionando:

- **Valores que a requisição deixa como estão.** O cartão **Campos personalizados** envia todos os valores de volta quando você salva um deles, então um valor guardado antes de essas verificações existirem, ou uma opção de lista suspensa removida desde então, nunca impede você de salvar os outros. Uma seleção múltipla mantém as entradas que já tinha.
- **Chaves que não são o nome de um campo personalizado de incidente**, como o `jiraIssueKey` que a [integração com o Jira](/docs/integrations/jira) grava.
- **Valores vazios.** `null` ou uma string vazia limpa um campo.
- **Valores copiados de um campo personalizado de monitor**, e gravações que o próprio OneUptime faz.
- **Obrigatório na criação.** A API nunca pede um campo.

Um incidente que um formulário ou a etapa **Criar: Incidente (um registro)** de um workflow declara a partir de um modelo (`createdIncidentTemplateId`) começa com os valores dos campos personalizados do modelo, mesclados campo a campo sob os que ele envia (veja [Como um modelo é aplicado](#como-um-modelo-é-aplicado)). Uma chave de API não pode declarar a partir de um modelo: uma requisição que envia `createdIncidentTemplateId` é recusada.

### Renomear um campo

Os valores são guardados sob o nome do campo, então renomear um campo precisa movê-los. Quando você salva um novo **Nome do campo**, o OneUptime move o valor do campo para o novo nome em todo incidente e em todo modelo de incidente do projeto, e atualiza as visualizações salvas da lista de incidentes que mostram o campo ou filtram por ele. A movimentação não inicia nenhum workflow **Ao atualizar: Incidente**, e não muda o horário da última atualização de nenhum incidente. A **Variável de modelo** do campo fica como estava, então os modelos de notas, os modelos personalizados de notificação aos assinantes e as integrações por webhook que a usam continuam funcionando. Os campos personalizados de todos os outros recursos são renomeados do mesmo jeito, e um campo que copia um campo de monitor continua a copiá-lo com o novo nome.

Duas renomeações são recusadas: uma para um nome que outro campo personalizado de incidente já tem (comparado sem diferenciar maiúsculas e minúsculas), e uma requisição à API que renomearia vários campos de uma vez. Workflows e clientes da API que leem ou gravam um valor pelo nome antigo do campo precisam passar a usar o novo.

Depois de uma renomeação, o campo contém só os próprios valores. Excluir um campo deixa os valores dele nos incidentes que os tinham, então os incidentes ainda podem ter, sob o novo nome, valores de um campo que foi excluído; a renomeação os limpa, em vez de mostrá-los como respostas deste campo ou enviá-los aos assinantes. Todo incidente e todo modelo se movem juntos: se a movimentação falhar, nenhum deles muda, o campo mantém o nome antigo e o salvamento informa um erro, então você pode simplesmente tentar de novo. Um campo **criado** com o nome de um campo excluído é diferente: ele mostra os valores que aquele campo deixou para trás, e os envia aos assinantes assim que **Incluir nas notificações aos assinantes** estiver ativado.

Excluir um campo deixa as perguntas que o pedem em todo [formulário](/docs/forms/building#campos-personalizados) do projeto, mas elas não são mais feitas: o construtor de formulários marca cada uma para você excluir. Um campo recriado com o mesmo nome é um campo novo, e não é perguntado em um formulário até alguém adicioná-lo ali. Os modelos de incidente mantêm a configuração **Campos personalizados na criação** deles para esse campo.

### Alterar as opções de uma lista suspensa

As opções de um campo **Lista suspensa (seleção única)** ou **Lista suspensa (seleção múltipla)** podem ser alteradas a qualquer momento: abra **Editar** na linha do campo. Um incidente guarda o texto da opção que recebeu, então o que uma mudança faz com os incidentes que têm uma opção depende da mudança:

| O que você faz com uma opção             | O que acontece com os incidentes que a têm                                                                         |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| **Adicionar** uma                        | Nada. Ela passa a ser oferecida.                                                                                   |
| **Renomeá-la** (mudar o texto)           | Eles mostram o novo nome. Abaixo da opção, o formulário diz quantos incidentes o farão.                            |
| **Retirá-la** (a lixeira ao lado)        | Eles a mantêm, mostrada como _já não é uma opção_, a menos que você escolha outra opção para eles em **Já não são opções**. |
| **Arrastá-la** pela alça                 | Nada. Só muda a ordem em que as opções são listadas.                                                               |

Quando o formulário abre, ele conta quantos incidentes têm cada valor. **Já não são opções** lista cada opção que você retira e que um incidente ainda tem, e cada valor que os incidentes têm e que nunca foi uma opção (um gravado pela API, por exemplo), cada um com quantos incidentes o têm. Para cada um, mantenha-o como está ou escolha a opção que esses incidentes devem ter no lugar. **Desfazer** traz de volta uma opção retirada por engano.

Quando você salva, uma opção renomeada e um valor para o qual você escolhe uma opção são movidos: em todo incidente e em todo modelo de incidente do projeto, nas visualizações salvas da lista de incidentes que filtram por eles, e nas respostas que os [modelos de formulário](/docs/forms/building) dão para o campo. Uma pergunta de um formulário que só aparece para essa opção continua a aparecer para ela. Como em um campo renomeado, a movimentação não inicia nenhum workflow **Ao atualizar: Incidente** e não muda o horário da última atualização de nenhum incidente; se falhar, nada se move e o campo mantém as opções antigas. Workflows, clientes da API e configurações do Terraform que gravam uma opção pelo texto antigo precisam do texto novo.

Um incidente cujo valor o campo dele não oferece mais mostra o valor, marcado como _já não é uma opção_, na página **Campos personalizados** dele e na lista de incidentes. Editar os outros campos dele mantém o valor; escolha outra opção para mudá-lo.

Os campos personalizados de todos os outros recursos funcionam do mesmo jeito: monitores, alertas, eventos de manutenção, páginas de status, políticas de plantão, equipes, membros de equipe e itens de inventário. Renomear uma opção de um campo de monitor, ou adicionar uma, faz o mesmo nos campos de incidente, de alerta e de manutenção programada que o copiam (veja [Campos copiados de um monitor](#campos-copiados-de-um-monitor)), para que eles continuem oferecendo todo valor que copiam.

Pela API, envie a nova lista como `dropdownOptions`, e as renomeações em `miscDataProps`:

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Cada `to` precisa ser uma das opções do campo depois de salvo, e cada `from` só pode ser renomeado uma vez. Sem `renamedDropdownOptions`, a lista muda e todo valor guardado fica como está, que é também o que acontece ao mudar `dropdown_options` no Terraform.

### Terraform

As configurações ficam no recurso `oneuptime_incident_custom_field` como `sort_order`, `show_on_create`, `is_required_on_create` e `include_in_subscriber_notifications`. `variable_key` é somente leitura: a chave que o OneUptime formou quando o campo foi criado.

Omita `sort_order` e um campo novo vai para o fim da lista. Um número que você dá é mantido como você o escreveu, e nenhum outro campo se move por ele, mesmo quando outro campo já o tem: dos dois, o mais antigo é mostrado primeiro.

## Medições

Uma medição é o tempo entre dois momentos de um incidente. O **tempo até a confirmação** é o tempo desde que um incidente é declarado até alguém confirmá-lo; o **tempo até a resolução** vai de quando ele é declarado até ser resolvido. Você configura uma medição uma vez, e o OneUptime a calcula para todo incidente, incluindo os passados, e a coloca em um gráfico, para você ver se sua equipe está ficando mais rápida.

Vá em **Incidentes → Configurações → Campos e fluxo de trabalho → Medições** (`/dashboard/{projectId}/incidents/settings/measurements`) e escolha **Criar: Incident Measurement**. Cada definição tem um **nome**, um **ponto de início** e um **ponto de fim**. A **chave** permanente dela é formada a partir do nome enquanto você digita — «Time to Detect» gera `time-to-detect` — então não há nada a preencher. Para escolher uma chave própria, escolha **Editar** ao lado dela antes de criar a medição.

```mermaid title="Uma medição é o tempo entre dois momentos"
flowchart TB
    declared["O incidente é declarado"] -->|"Tempo até a confirmação"| acknowledged["O incidente é confirmado"]
    declared -->|"Tempo até a resolução"| resolved["O incidente é resolvido"]
    resolved -->|"Tempo até o post-mortem"| postmortem["O post-mortem é publicado"]
```

Alertas e eventos de manutenção têm o mesmo recurso, em **Alertas → Configurações → Modelos e campos → Medições** e **Manutenção programada → Configurações → Medições**. Tudo o que vem abaixo vale para os três, cada um com seus próprios momentos.

### Medições prontas

O formulário abre em **O que você quer medir?**. Escolha uma destas e o nome, a descrição e os dois momentos dela são preenchidos: **Próximo** mostra os momentos, e a medição é criada a partir dessa última etapa.

| Onde                  | Medição                                        | Começa quando                                    | Termina quando            |
| --------------------- | ---------------------------------------------- | ------------------------------------------------ | ------------------------- |
| Incidentes            | **Tempo até a confirmação**                    | O incidente é declarado                          | O incidente é confirmado  |
| Incidentes            | **Tempo até a confirmação após o acionamento** | Alguém é acionado pela primeira vez                 | O incidente é confirmado  |
| Incidentes            | **Tempo até a resolução**                      | O incidente é declarado                          | O incidente é resolvido   |
| Incidentes            | **Tempo até o post-mortem**                    | O incidente é resolvido                          | O post-mortem é publicado |
| Alertas               | **Tempo até a confirmação**                    | O alerta é criado                                | O alerta é confirmado     |
| Alertas               | **Tempo até a confirmação após o acionamento** | Alguém é acionado pela primeira vez                 | O alerta é confirmado     |
| Alertas               | **Tempo até a resolução**                      | O alerta é criado                                | O alerta é resolvido      |
| Manutenção programada | **Atraso no início**                           | A manutenção deve começar conforme o programado  | A manutenção começa       |
| Manutenção programada | **Excesso de tempo**                           | A manutenção deve terminar conforme o programado | A manutenção termina      |
| Manutenção programada | **Duração da manutenção**                      | A manutenção começa                              | A manutenção termina      |

Escolha **Outra coisa** para escolher você mesmo os dois momentos. Um nome que você digitou é mantido quando você escolhe uma destas.

### Escolher os dois momentos

A segunda etapa, **Início e fim**, tem **Começa quando** e **Termina quando**. Cada um lista, em palavras simples, os momentos em que uma medição pode começar ou terminar. Uma medição nova começa quando o incidente é declarado, então na maioria das vezes você só escolhe onde ela termina.

| Momento                                            | Quando acontece                                                              | Guardado na API como                                  |
| -------------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **O incidente é declarado**                        | Quando o incidente começou no OneUptime: quando foi criado, a menos que alguém tenha definido um horário anterior. | `Declared At` (`Timeline Start` é o mesmo instante) |
| **Alguém é acionado pela primeira vez**               | Quando uma política de plantão ou um acionamento direto notifica alguém sobre o incidente pela primeira vez — veja abaixo. | `First Paged At`                                      |
| **O incidente é confirmado**                       | Quando ele chega ao seu estado confirmado, ou a qualquer estado posterior (uma resolução direta desde o início também conta). | `State Role Entered`, função `Acknowledged` |
| **O incidente é resolvido**                        | Quando ele chega ao seu estado resolvido.                                    | `State Role Entered`, função `Resolved`               |
| **O post-mortem é publicado**                      | Quando o post-mortem do incidente é publicado.                               | `Postmortem Posted At`                                |
| **O incidente entra em um estado que você escolher** | Qualquer um dos seus estados de incidente. O formulário então pergunta qual. | `State Entered`, com o estado                       |
| **O impacto começa**                               | Quando os clientes foram afetados pela primeira vez — veja abaixo.           | `Impact Started At`                                   |
| **O incidente entra em seu primeiro estado**       | Quando ele chega ao estado em que os incidentes novos começam, como Identified. | `State Role Entered`, função `Created`             |
| **O incidente é criado no OneUptime**              | Geralmente o mesmo momento em que é declarado.                               | `Created At`                                          |

Os alertas começam em **O alerta é criado** e não têm post-mortem; a manutenção programada acrescenta **A manutenção deve começar conforme o programado** e **A manutenção deve terminar conforme o programado**, a janela prevista, ao lado de **A manutenção começa**, **A manutenção termina** e **A manutenção é concluída**.

Chegar a **confirmado** ou **resolvido** segue o estado que cumpre esse papel, então continua funcionando se você renomear ou substituir o estado. **Um estado que você escolher** fica preso a esse único estado.

### Mais campos

Algumas opções que a maioria das medições nunca muda ficam recolhidas em **Mais campos** no fim da etapa **Início e fim**, definidas com os padrões que a API também usa. Recolhido, o cabeçalho dele as nomeia e mostra as que foram alteradas.

- **Se o início acontecer mais de uma vez** e **Se o fim acontecer mais de uma vez** aparecem para um momento que chega a um estado. Um incidente reaberto pode chegar de novo ao mesmo estado. **Usar a primeira vez** é o padrão e corresponde aos tempos integrados de incidentes; **Usar a última vez** acompanha um incidente reaberto até sua última passagem.
- **Mostrar durações em** é a unidade que os gráficos da medição usam. **Automático** é o padrão: ele registra segundos, que os gráficos mostram como segundos, minutos, horas ou dias à medida que os números crescem. **Minutos**, **Horas** ou **Dias** mantêm um gráfico em uma só unidade. Cada ponto é gravado na unidade que você escolher, e mudá-la regrava os pontos da medição na nova unidade.
- **Resumo do gráfico** é como **Ver gráfico** resume muitos incidentes: **Média** por padrão, ou **Mediana**, o percentil 90, 95 ou 99, **A mais longa** ou **A mais curta**.
- **Mostrar nas páginas de incidentes** coloca a medição no cartão **Medições** da página de cada incidente (veja abaixo). Vem ativado por padrão; desative-o para uma medição que você só quer em gráfico. Alertas e manutenção programada o chamam de **Mostrar nas páginas de alertas** e **Mostrar nas páginas de eventos de manutenção**.

Editar uma medição acrescenta um interruptor **Habilitado**: desative-o para parar de medir incidentes. Os números dela saem dos gráficos e das páginas dos incidentes, inclusive dos anteriores, até você ativá-lo de novo.

### O que uma medição informa

| Status             | Significado                                                                                |
| ------------------ | ------------------------------------------------------------------------------------------ |
| **Recorded**       | Os dois momentos aconteceram. A duração está no incidente e no gráfico.                    |
| **Pendente**       | Um momento ainda não aconteceu, mas ainda pode acontecer — o incidente continua aberto.    |
| **Not Applicable** | Um momento nunca pode acontecer — o estado foi pulado, ou o horário nunca foi registrado.  |
| **Invalid**        | Os dois momentos aconteceram, mas o fim é anterior ao início. Seus horários registrados se contradizem. |

Só os valores **Recorded** viram pontos do gráfico. Um momento pulado não grava nada em vez de um zero, então não pode puxar uma média na direção dele.

**Invalid** é o status que vale vigiar. É o que uma medição diz quando a linha do tempo a partir da qual foi calculada está errada — por exemplo, um fim 17 minutos antes do início. Isso é deliberadamente mais chamativo do que um número de aparência plausível que ninguém questiona.

### Na página de cada incidente

A página de cada incidente mostra as próprias medições em um cartão **Medições**, logo abaixo de **Detalhes do incidente**, na ordem da lista desta página de configurações. Cada uma diz o que mede — **Declarado → Confirmado** — e o que mostra para este incidente:

| Ela mostra                            | Quando                                                                                                                           |
| ------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| Uma duração, como **4 minutos**       | Os dois momentos aconteceram (**Recorded**). Ela fica na unidade da medição: **Automático** se lê como os outros tempos da página, **1 hora e 5 minutos**, e **Horas** se lê **1,5 hora**. |
| **Em andamento há 12 minutos**        | O relógio começou e o fim ainda não aconteceu. Ele vai contando enquanto a página está aberta.                                   |
| **Ainda não começou**                 | O início ainda não aconteceu, ou é um horário que ainda vai chegar, como o início programado de um evento de manutenção.          |
| **Não alcançado**                     | O incidente está resolvido, e o momento que a medição esperava nunca chegou — um incidente resolvido sem ser confirmado, ou sem que ninguém tenha sido acionado. |
| **Não medido**                        | Um momento nunca pode acontecer (**Not Applicable**), com o motivo, como um estado pulado.                                        |
| **Termina antes de começar**          | Os horários registrados se contradizem (**Invalid**), com a distância entre eles.                                                 |
| **Ainda não calculado**               | O OneUptime ainda não a calculou para este incidente, como logo depois de a medição ser criada.                                   |

Uma medição cujo início ou fim você muda continua mostrando o valor antigo em cada incidente até o OneUptime recalculá-la, assim como o gráfico dela. Logo depois de uma mudança de estado pelo cabeçalho do incidente, o cartão mostra os novos valores assim que o OneUptime os calcula, geralmente na hora.

Alertas e eventos de manutenção têm o mesmo cartão nas páginas deles. Para um evento de manutenção, **Não alcançado** aparece depois que o evento termina: quando ele está no estado encerrado ou no concluído, ou em um estado próprio colocado depois do estado encerrado. Os momentos dele seguem as mesmas posições: **A manutenção começa**, **A manutenção termina** e **A manutenção é concluída** são as passagens para um estado em que o evento está em andamento, encerrado ou concluído a partir de um em que não estava — então um evento concluído direto do estado em andamento termina ali, um evento movido do estado encerrado direto para um estado próprio colocado depois do estado concluído é concluído ali, e seguir do estado concluído para um estado assim não conclui nada de novo. Veja [Eventos de manutenção](/docs/status-pages/subscribers#eventos-de-manutenção). O cartão fica de fora quando nenhuma medição habilitada tem **Mostrar nas páginas de incidentes** ativado, e para quem não pode ler medições.

### Início do impacto, e por que ele fica vazio

**Início do impacto** é um campo do incidente, e do alerta. Ele fica vazio por padrão e o OneUptime nunca o preenche. Ele é registrado por um formulário de incidente que pergunta quando o impacto começou (veja [Formulários](/docs/forms/index)), ou pela API. Até ser registrado, uma medição que começa ou termina em **O impacto começa** não tem número para aquele incidente.

É exatamente essa a ideia. `Declared At` registra quando o OneUptime ficou sabendo, o que, para um incidente disparado por um monitor, é quando os critérios foram processados — não quando o impacto começou. Se «Time to Detect» usasse por padrão como início o mesmo horário que seu fim usa, todo incidente informaria zero e o gráfico diria «detectamos instantaneamente». Um campo vazio e uma medição **Not Applicable** dizem a verdade: ninguém registrou quando isso começou.

### Tempo até a confirmação após o acionamento

O **Tempo até a confirmação** conta a partir de quando o incidente é declarado, então um incidente sobre o qual ninguém é acionado até de manhã aparece como horas de espera que ninguém de plantão viu. Já o **Tempo até a confirmação após o acionamento** conta a partir de **Alguém é acionado pela primeira vez**: a primeira vez que uma política de plantão ou um acionamento direto notificou alguém sobre o incidente. Ele termina quando o incidente é confirmado, pela mesma regra do tempo até a confirmação.

O OneUptime registra esse momento no incidente, e no alerta, como `First Paged At`, uma única vez, e nunca o altera. Só conta um acionamento que de fato foi enviado: na **Linha do tempo de execução** de uma política de plantão ou de um acionamento direto, uma pessoa cujo acionamento foi enviado, confirmado ou escalonado. Uma etapa marcada como **Não enviado** ou que terminou em **Erro** não conta, nem uma política que começou mas não acionou ninguém, como uma cujo agendamento não tinha ninguém de plantão. Incidentes cujo acionamento aconteceu antes de `First Paged At` existir recebem esse momento a partir das suas execuções de plantão.

Um incidente sobre o qual ninguém foi acionado não tem valor: **Ainda não começou** enquanto está aberto, e **Não alcançado** depois de resolvido. O gráfico pode ser dividido por severidade, para você ver com que rapidez cada severidade é atendida depois que alguém é acionado. A página do incidente também mostra isso: abaixo do estado que o confirmou, o cabeçalho acrescenta quanto tempo depois do primeiro acionamento isso foi, como **4 minutos após o acionamento**. A métrica de tempo até a confirmação e o MTTA nos resumos do Slack e do Microsoft Teams continuam contando a partir de quando o incidente foi declarado.

### Corrigir um horário errado

Toda medição é recalculada do zero sempre que os dados por baixo dela mudam — uma entrada da linha do tempo de estados criada, editada ou excluída, `Impact Started At`, `Declared At` ou `Postmortem Posted At` corrigido no incidente, ou o envio do primeiro acionamento dele. Nada é remendado aos poucos, então não há valor desatualizado para consertar.

O campo **Começa em** de uma entrada da linha do tempo de estados é editável. Se um incidente foi confirmado às 09:12, mas a entrada diz 09:29, corrija a entrada e toda medição derivada dela se move junto. A entrada anterior passa a terminar no novo horário, que deve ficar entre os inícios das entradas anterior e seguinte.

### Gráficos, API e Terraform

Escolha **Ver gráfico** em uma medição para abrir o gráfico dela no explorador de métricas, no último mês, resumido do jeito dela. Cada medição habilitada grava uma métrica chamada `oneuptime.incident.measurement.<key>`, que você também pode adicionar a qualquer painel. Os alertas usam `oneuptime.alert.measurement.<key>` e a manutenção programada usa `oneuptime.scheduled-maintenance.measurement.<key>`. A coluna **Chave** da lista, oculta por padrão, mostra a chave de cada medição.

As definições são recursos comuns da API, então o provedor do Terraform as gerencia como `oneuptime_incident_measurement`, `oneuptime_alert_measurement` e `oneuptime_scheduled_maintenance_measurement`. Os valores calculados são somente leitura e aparecem como fontes de dados. Omitidas, as opções em **Mais campos** assumem os mesmos padrões do painel: `unit` é `seconds` (ou `minutes`, `hours`, `days`), `aggregation_type` é `Avg` (ou `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), e `start_state_occurrence` e `end_state_occurrence` são `First` (ou `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) é `true`.

A **chave** é permanente porque faz parte do nome da métrica — mudá-la deixaria a série órfã. Renomeie a medição à vontade; a chave fica.

Pela API e no Terraform, a chave também pode ser omitida: ela é formada a partir do nome, com `-2`, `-3` e assim por diante acrescentados quando outra medição do projeto já a tem. Uma chave que você envia é mantida como você a escreveu. Ela precisa ter letras minúsculas, números e hifens, começar com uma letra ou um número, ter no máximo 50 caracteres, e nenhuma outra medição do projeto pode tê-la.

### Migrar de outra plataforma de incidentes

Se você vem de uma ferramenta com definições declarativas de medições, elas se traduzem diretamente:

| A medição deles         | Configure aqui como                                                                                 |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Outra coisa**: **O impacto começa** → **O incidente é declarado**                                 |
| Time to Acknowledge     | O **Tempo até a confirmação** pronto                                                                |
| Time to Mitigate        | **Outra coisa**: **O incidente é declarado** → **O incidente entra em um estado que você escolher**, um estado **Mitigado** que você adiciona entre Confirmado e Resolvido |
| Time to Resolve         | O **Tempo até a resolução** pronto                                                                  |

Time to Mitigate precisa de um estado que não existe por padrão. Adicione-o em **Incidentes → Configurações → Estados e gravidades → Estado do incidente** — um estado novo é adicionado logo acima do estado resolvido, e você pode arrastá-lo para qualquer lugar entre os outros.

> [!NOTE]
> **Uma coisa a saber sobre o histórico.** Uma medição que você cria hoje também é calculada para os incidentes passados, em segundo plano: o valor em cada incidente e o ponto dele no gráfico. Mudar onde uma medição começa ou termina, ou a unidade dela, a recalcula para todo incidente. Para manter os números antigos, crie uma medição nova em vez disso.

## Funções de incidente

As funções de incidente são os papéis com nome a que você atribui pessoas durante uma resposta. Defina-as em **Incidentes → Configurações → Campos e fluxo de trabalho → Funções de incidente** (`/dashboard/{projectId}/incidents/settings/roles`). A tabela lista o nome e a descrição de cada função.

Um projeto novo começa com uma função, **Comandante do incidente**, a pessoa responsável pela resposta. O OneUptime a preenche para você: quando você declara um incidente pelo painel sem escolher ninguém para a função, você se torna o Comandante do incidente dele, e um incidente que ainda não tem um recebe a primeira pessoa que muda o estado dele, a menos que ela já tenha outra função nele. Comandante do incidente pode ser renomeada, mas não excluída, e é sempre ocupada por uma pessoa. O **Excluir** dela fica bloqueado, e diz por quê.

Adicione as outras funções que sua equipe usa, como Respondedor, Responsável pela comunicação ou Escriba, com **Criar: Função no incidente**. O formulário tem uma página: um nome e uma descrição, e depois **Mais campos**, recolhido, com **Permitir vários usuários**, o ícone da função e a cor dela. A cor de uma função nova já vem escolhida, uma que as funções da lista ainda não usam, e o ícone é opcional, então você só abre **Mais campos** para mudá-los. Uma função é ocupada por uma pessoa por incidente, a menos que você ative **Permitir vários usuários**. Enquanto alguém a ocupa, uma segunda pessoa é recusada, também pela API e em um fluxo de trabalho, com o nome de quem a ocupa: passe-a adiante com **Reatribuir**. Os projetos criados por versões anteriores do OneUptime também começavam com Responder, Communications Lead e Observer. Eles as mantêm até você excluí-las. No OneUptime Cloud, adicionar ou alterar uma função requer o plano **Growth** ou superior.

As funções são só definições. Você atribui pessoas a elas incidente por incidente — o assistente de declaração pergunta isso na etapa **Plantão e funções**, com um campo **Atribuir funções do incidente**, e cada incidente tem uma página **Funções** no menu lateral. Os critérios de um monitor e uma regra de agrupamento de incidentes podem escolher pessoas para elas com antecedência. Cada um desses formulários pergunta com os mesmos cartões, um por função: uma função marcada como **Principal** é Comandante do incidente ou outra função principal, e uma função que aceita uma pessoa retira o seletor dela depois que tem uma. No cartão **Funções** de um incidente, uma função que aceita várias pessoas oferece **Add More**. **Reatribuir** passa uma função da pessoa que a tem para outra em um só passo, e exige permissão para alterar as funções do incidente (**Edit Incident Member** em uma função personalizada); **Remover** tira alguém de uma função, e exige **Delete Incident Member**. Em um incidente que a sua permissão não alcança, porque ela está limitada a alguns rótulos ou aos incidentes de que você é proprietário, eles ficam bloqueados e dizem por quê.

### Arquivar uma função

Arquive uma função que sua equipe não usa mais pelo menu **⋯** da sua linha, em vez de excluí-la. Quem a tem em um incidente a mantém, mas ninguém pode recebê-la novamente: os seletores de funções a deixam de fora, ou só a mostram com as pessoas que a têm, e a API a recusa. A função principal, e qualquer função que não possa ser excluída, não podem ser arquivadas. As funções arquivadas são listadas à parte, na seção recolhida **Funções de incidente arquivadas**, onde **Desarquivar** devolve uma.

## Prefixos de número

Todo incidente recebe um número de um contador do projeto. Sem prefixo, ele aparece como `#42`; com um, aparece como `INC-42`. Se sua equipe diz «INC-42» em voz alta, faça o produto dizer isso também. Os projetos novos começam com `INC-` para incidentes e `IE-` para episódios de incidente.

Vá em **Incidentes → Configurações → Numeração** (`/dashboard/{projectId}/incidents/settings/numbering`). O cartão **Prefixo do número** tem uma linha para **Incidentes** e uma para **Episódios de incidentes**. Cada uma mostra o prefixo dela e um exemplo do número que ele forma: `INC-`, e depois **Exemplo:** `INC-42`. Um projeto sem prefixo mostra **Sem prefixo** e `#42`.

:::steps
1. Clique em **Atualizar**. A caixa de diálogo **Editar prefixo do número** se abre, com dois campos: **Prefixo de número de incidente** (texto de exemplo `INC-`) e **Prefixo de número de episódio de incidente** (texto de exemplo `IE-`).
2. Digite o prefixo. Abaixo de cada campo, **Pré-visualização:** mostra o número enquanto você digita, então você vê `OPS-42` antes de salvar `OPS-`. Deixe um campo vazio para voltar ao `#`.
3. Clique em **Salvar alterações**. Os incidentes e episódios criados a partir de agora recebem o novo prefixo.
:::

Um prefixo:

- tem até 20 caracteres;
- usa letras (de qualquer alfabeto), dígitos e `-` `_` `.` `/` `:` `#` — sem espaços, e nada que o Markdown, o Slack ou o HTML leriam como formatação;
- não termina com um dígito, que se juntaria ao número: `SEV1` transformaria o incidente 42 em `SEV142`.

A caixa de diálogo diz o que está errado antes de você salvar, e a API recusa os mesmos prefixos. Os espaços em volta de um prefixo são removidos.

**O que um novo prefixo muda.** Só os incidentes e episódios criados depois de você salvar recebem o novo prefixo. Cada um dos existentes mantém o número que recebeu: o valor com prefixo é guardado no incidente como `incidentNumberWithPrefix`, que é o que a lista de incidentes, o cabeçalho do incidente, as notificações e os nomes dos canais do Slack e do Microsoft Teams do incidente usam. O contador continua: se o último incidente foi `INC-41` e você muda para `OPS-`, o próximo é `OPS-42`.

Proprietários do projeto, Administradores do projeto e qualquer pessoa com **Edit Project** podem alterar os prefixos. Todos os outros os veem com o botão **Atualizar** bloqueado.

Alertas e eventos de manutenção têm a mesma página: **Alertas → Configurações → Numeração** para os números de alertas e de episódios de alertas (`ALT-` e `AE-` em projetos novos), e **Manutenção programada → Configurações → Numeração** para os números de eventos (`SM-`). Nos três, os endereços antigos da página continuam funcionando e abrem **Numeração**: **Mais configurações** (`…/settings/more`) e **Prefixo do número** (`…/settings/number-prefix`).

## Próximos números

Cada incidente novo recebe o número depois do mais alto usado até agora, e cada episódio novo também: `INC-1`, `INC-2`, `INC-3` desde o primeiro de um projeto. Vindo de outra ferramenta? Faça os números do OneUptime começarem depois do último dessa ferramenta, para que um número nunca indique dois incidentes diferentes: uma equipe cujo último incidente na ferramenta antiga foi `INC-2345` define o próximo número como `2346`, ou como `10000` para distinguir num relance os incidentes do OneUptime.

O cartão **Próximo número**, abaixo de **Prefixo do número** na mesma página, tem uma linha para **Incidentes** e uma para **Episódios de incidentes**. Cada uma mostra o número que o próximo recebe, com o prefixo, e depois **Mais alto até agora:** e o número mais alto usado, ou **Nenhum usado ainda**.

:::steps
1. Clique em **Atualizar** no cartão **Próximo número**. A caixa de diálogo **Editar próximo número** abre, com **Próximo número de incidente** e **Próximo número de episódio de incidente**, cada um preenchido com o número que vem a seguir e dizendo o que precisa superar.
2. Digite o número que o próximo deve receber. Abaixo de cada campo, **Pré-visualização:** o mostra com o prefixo, então você vê `INC-10000` antes de salvar `10000`.
3. Clique em **Salvar alterações**. O próximo incidente recebe esse número, e os seguintes contam a partir dele: `INC-10000`, `INC-10001`.
:::

Um próximo número:

- é um número inteiro de 1 a 1.000.000.000;
- precisa ser maior que o número mais alto usado até agora — incidentes excluídos também contam —, para que um número nunca seja usado duas vezes;
- pode ser baixado de novo enquanto nenhum incidente o usou: um erro de digitação como `100000` em vez de `10000` é desfeito salvando `10000`.

A caixa de diálogo diz o que está errado antes de você salvar, e só os números que você mudou são salvos. O servidor verifica as mesmas regras e, se um incidente pegou o número enquanto a caixa de diálogo estava aberta, ele avisa e a caixa de diálogo mostra o novo número mais alto.

**O que um novo próximo número muda.** Incidentes e episódios existentes mantêm seus números. O servidor atribui cada número em um único passo enquanto o registro é criado, então incidentes declarados no mesmo momento — por um monitor, um workflow e uma pessoa — recebem cada um o seu número, mesmo enquanto alguém muda o próximo número. Na API e no Terraform, o próximo número é onde os números começam: `incidentNumbersStartAt` e `incidentEpisodeNumbersStartAt` do projeto (`incident_numbers_start_at` e `incident_episode_numbers_start_at` no Terraform). Um valor igual ou menor que o número mais alto usado é recusado, e o valor já definido, enviado de novo, é aceito, então um apply do Terraform continua funcionando depois que os incidentes o ultrapassaram.

Proprietários do projeto, Administradores do projeto e qualquer pessoa com **Edit Project** podem alterar os próximos números, como os prefixos. Todos os outros os veem com o botão **Atualizar** bloqueado.

Alertas e eventos de manutenção têm o mesmo cartão em suas páginas **Numeração**: **Próximo número de alerta** e **Próximo número de episódio de alerta**, e **Próximo número de manutenção programada**. [Importar de outra ferramenta](/docs/moving-to-oneuptime/incident-io) traz a sua configuração, não os seus incidentes passados, então deixa os números como estão: defina os próximos números antes de o primeiro incidente ser declarado no OneUptime.

## Interruptores de alertas vinculados

Vincular alertas a um incidente nunca muda o estado deles por si só. Três interruptores do projeto, no cartão **Alertas vinculados** de **Incidentes → Configurações → Campos e fluxo de trabalho → Alertas vinculados** (`/dashboard/{projectId}/incidents/settings/linked-alerts`), mantêm o incidente e seus alertas vinculados em sincronia: os dois primeiros deixam o incidente levar consigo seus alertas vinculados, e o terceiro deixa os alertas resolverem o incidente:

- **Confirmar alertas vinculados quando o incidente for confirmado** — confirmar o incidente confirma todo alerta vinculado que ainda não está confirmado, o que interrompe os escalonamentos de plantão desses alertas.
- **Resolver alertas vinculados quando o incidente for resolvido** — resolver o incidente resolve todo alerta vinculado que ainda não está resolvido, exceto um alerta que ainda esteja vinculado a outro incidente não resolvido.
- **Resolver incidente quando todos os alertas vinculados forem resolvidos** — resolver o último alerta não resolvido vinculado a um incidente aberto resolve também o incidente. Um alerta vinculado a vários incidentes resolve cada um cujos outros alertas vinculados já estão resolvidos.

Os dois primeiros vêm ativados em projetos novos; um projeto criado antes de eles virem ativados por padrão mantém a configuração que tinha. O terceiro fica desativado até você ativá-lo, pois resolver um incidente pode atualizar suas páginas de status e notificar os assinantes delas. Cada um é um interruptor que é salvo assim que você o altera. Só Proprietários do projeto e Administradores do projeto podem alterá-los; para todos os outros, os interruptores ficam bloqueados e dizem qual permissão é necessária. Os estados são comparados pela ordem, então os estados personalizados contam; os alertas nunca voltam, reabrir um incidente não reabre os alertas dele, e um alerta vinculado a um incidente que já está confirmado ou resolvido é alinhado enquanto é vinculado. Ativar um dos dois primeiros entrega os estados dos alertas vinculados ao incidente: quem pode mudar o estado de um incidente, ou vincular um alerta a um incidente que já está confirmado ou resolvido, também move os alertas, sem precisar de permissão para editar alertas. Ativar o terceiro entrega a resolução do incidente aos alertas dele: quem resolve o último deles resolve o incidente, sem precisar de permissão para alterá-lo. [Alertas vinculados](/docs/incidents/linked-alerts) tem as regras completas, incluindo por que resolver um alerta cujo monitor ainda está falhando faz o monitor gerar um novo.

## Participação em episódios

Um incidente pode estar em vários episódios ao mesmo tempo. **Incidentes → Configurações → Campos e fluxo de trabalho → Participação em episódios** (`/dashboard/{projectId}/incidents/settings/episode-membership`) tem um único interruptor, **Um incidente só pode estar em um episódio**: enquanto ele está ativado, um incidente que está em um episódio não é adicionado a nenhum outro, nem pelo painel, nem pela API, por um fluxo de trabalho ou por uma regra de agrupamento, até ser tirado desse episódio. Ele fica desativado até você ativá-lo e é salvo assim que você o altera. Só Proprietários do projeto e Administradores do projeto podem alterá-lo; para todos os outros, o interruptor fica bloqueado e diz qual permissão é necessária. Ativá-lo não tira nenhum incidente de um episódio. [Um só episódio por incidente](/docs/incidents/episodes#um-só-episódio-por-incidente) explica o que cada forma de adicionar faz enquanto ele está ativado.

## Política de plantão

Selecionar uma política de plantão ao declarar um incidente é opcional por padrão. **Incidentes → Configurações → Campos e fluxo de trabalho → Política de plantão** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) tem uma chave, **Exigir uma política de plantão ao declarar um incidente**: enquanto estiver ativada, qualquer pessoa que declarar um incidente aberto manualmente — no painel, no Slack ou no Microsoft Teams — deve escolher pelo menos uma política de plantão ou usar um modelo de incidente que já defina uma. Ela fica desativada até que você a ative e salva imediatamente. Apenas Proprietários do projeto e Administradores do projeto podem alterá-la; para os demais, fica bloqueada indicando a permissão necessária. Ativá-la exige pelo menos uma política de plantão ativa no projeto e, enquanto estiver ativada, a última política ativa não pode ser excluída nem arquivada. Registrar um incidente que já começa reconhecido ou resolvido continua deixando a política opcional, e incidentes abertos por monitores, regras, fluxos de trabalho, formulários ou pela API não são afetados. Enquanto estiver ativada, **Iniciar incidentes declarados manualmente como reconhecidos** não tem efeito porque todo incidente aberto declarado manualmente aciona uma política de plantão. Pela API, a chave é o campo `requireOnCallPolicyWhenDeclaringIncident` do projeto.

## Retenção de dados

Os incidentes resolvidos ficam até alguém excluí-los, cada um com sua linha do tempo de estado, notas, feed e logs de notificação, então o banco de dados de um projeto movimentado não para de crescer. **Incidentes → Configurações → Retenção de dados** (`/dashboard/{projectId}/incidents/settings/data-retention`) os exclui depois que estão resolvidos há tempo suficiente. O cartão **Incidentes resolvidos** pergunta **Excluir após**: **Nunca**, como todo projeto começa, ou um período de 30 dias a 3 anos. A escolha é salva na hora, e um período que exclui mais do que antes pede confirmação primeiro, com **Excluir incidentes antigos**. A pergunta diz quantos incidentes saem agora, como **Isto exclui 4.512 incidentes agora.** ou **Ainda não há nada antigo o suficiente para excluir.**; acima de 10.000, ela diz que a mudança exclui mais do que isso.

A cada hora, cada incidente resolvido há mais tempo que isso é excluído com tudo o que está ligado a ele: sua linha do tempo de estado, notas, feed, proprietários, logs de notificação e execuções de plantão, além dos arquivos anexados às notas e ao post-mortem dele. Um arquivo fica enquanto outra coisa ainda o usa, como uma nota de outro incidente. Excluir você mesmo um incidente leva esses arquivos junto da mesma forma. O período conta a partir da última mudança de estado do incidente, então um que ficou aberto por um ano e foi resolvido na semana passada fica pelo período inteiro. Um episódio é excluído quando está resolvido há o mesmo tempo e não resta nenhum de seus incidentes. As páginas de status deixam de mostrar os incidentes excluídos, nada do que foi excluído pode ser recuperado e os números de incidente nunca são reutilizados. Um projeto com anos de incidentes resolvidos se atualiza em algumas execuções de hora em hora.

Não importa há quanto tempo foi resolvido, um incidente fica:

- enquanto não estiver resolvido;
- enquanto **Manter incidentes com post-mortem concluído** estiver ativado e o post-mortem dele estiver em um dos **Status de post-mortem que mantêm um incidente**: **Concluído**, a menos que você escolha outros. Adicione seus próprios status que indicam que um post-mortem está escrito, como um status **Publicado**; **Não necessário** não mantém nada, a menos que você o adicione. Esse interruptor fica no mesmo cartão, vem ativado e pede confirmação antes de ser desativado, como acontece ao tirar um status. Enquanto estiver ativado, um episódio com post-mortem escrito também fica;
- enquanto estiver em um episódio que ainda está aberto, ou que foi resolvido há menos tempo que o período escolhido.

Só Proprietários do projeto e Administradores do projeto podem alterar essas configurações. Na API, elas são `incidentRetentionInDays` do projeto, `0` para **Nunca**, `keepIncidentsWithCompletedPostmortem` e `keepIncidentsInPostmortemStatusIds`, os ids dos status de post-mortem que mantêm um incidente, vazio para o status **Concluído**. Os alertas têm uma configuração própria: veja [Regras e configurações de alertas](/docs/alerts/settings#retenção-de-dados).

### Um limite para o servidor inteiro

Em um servidor auto-hospedado, um administrador master pode sujeitar todos os projetos a um limite em **Painel do administrador → Configurações → Servidor → Retenção de dados**. Os cartões **Incidentes resolvidos** e **Alertas resolvidos** perguntam cada um **Manter por no máximo**, o período mais longo que qualquer projeto os mantém, inclusive os projetos em **Nunca**, e **Novos projetos excluem após**, como um projeto novo começa. Eles começam em **Sem limite** e **Nunca**, então nada muda até um administrador master escolher um período, e definir um limite diz primeiro quantos projetos ele alcança. Sob um limite, o **Excluir após** de um projeto mostra o período pelo qual ele realmente mantém os incidentes, com **Nunca** e os períodos mais longos bloqueados e uma linha como **Seu servidor mantém os incidentes resolvidos por no máximo 1 ano.** A configuração própria do projeto é guardada, então retirar o limite a devolve. Enquanto um projeto mantiver incidentes com post-mortem concluído, eles também ficam sob o limite.

> [!NOTE]
> Em uma instalação auto-hospedada, o PostgreSQL reutiliza o espaço deixado pelas linhas excluídas, mas não o devolve ao disco. Para reduzir o banco de dados depois de uma primeira limpeza grande, execute `VACUUM FULL` nas maiores tabelas durante uma janela de manutenção, já que ele bloqueia cada tabela enquanto a reescreve, ou use `pg_repack`, que não bloqueia.

## Regras executadas quando um incidente é criado

**Incidentes → Regras** contém oito mecanismos de regras, e **Incidentes → IA → Configurações** mais um, em **Mais configurações**: **Regras de IA**. Todos fazem o mesmo trabalho — olhar para um incidente no momento em que ele é criado, e agir se ele corresponder — mas diferem no que fazem e em como várias regras que correspondem se resolvem. Uma segunda tabela ali em **Mais configurações**, **Regras de post-mortem**, olha um incidente quando ele é resolvido, em vez disso: para quais incidentes resolvidos o OneUptime AI redige um post-mortem, e quais modelos o rascunho pode seguir. Veja [Post-mortems](/docs/incidents/postmortems#escolher-quais-incidentes-recebem-um-rascunho-e-o-modelo-dele).

```mermaid title="As regras por que um incidente novo passa, em ordem"
flowchart TB
    created["Incidente criado"] --> privacy["Regras de privacidade: privado ou não"]
    privacy --> owner["Regras de proprietário: adicionar proprietários"]
    owner --> label["Regras de rótulos: adicionar rótulos"]
    label --> oncall["Regras de plantão: adicionar políticas"]
    oncall --> runbook["Regras de runbook: iniciar runbooks"]
    runbook --> execute["As políticas de plantão são executadas"]
```

As regras de agrupamento, de SLA, de lembrete e de IA também agem sobre o novo incidente, cada uma por conta própria: veja cada regra abaixo.

- **Regras de agrupamento** — agrupam incidentes relacionados em episódios. As regras são avaliadas de cima para baixo na lista; arraste uma regra para mudar a posição dela. Tratadas em detalhe abaixo.
- **Regras de plantão** — executam políticas de plantão para os incidentes que correspondem. Tratadas em detalhe abaixo.
- **Regras de proprietário** — atribuem proprietários automaticamente.
- **Regras de runbook** — iniciam um [runbook](/docs/runbooks/index) quando um incidente corresponde.
- **Regras de IA**, em **IA** → **Configurações** — quais incidentes novos o OneUptime AI investiga e, enquanto **Corrigir novos incidentes automaticamente** está ativado, quais corrige, e como: perguntando antes de corrigir ou não, e os runbooks que o OneUptime AI pode executar. Sem nenhuma regra, todo incidente novo é investigado, e corrigido enquanto a correção está ativada. Uma regra também pode fazer o OneUptime AI esperar e investigar só os incidentes ainda abertos após esses minutos. Se uma investigação de IA estiver na fila para o incidente, a correção começa quando ela termina, com a análise dela em mãos. Veja [AI SRE](/docs/ai/ai-sre).
- **Regras de privacidade** — decidem se um incidente que corresponde é privado.
- **Regras de Rótulos** — aplicam rótulos automaticamente.
- **Regras de SLA** — acompanham os tempos de resposta e de resolução. As regras são avaliadas de cima para baixo na lista; arraste uma regra para mudar a posição dela.
- **Regras de lembrete** — lembram periodicamente os proprietários de um incidente enquanto ele continua aberto. As regras são avaliadas de cima para baixo na lista e a primeira regra que corresponde vence; arraste uma regra para mudar a posição dela. A regra de um incidente é reavaliada, e a espera até o próximo lembrete dele recomeça, quando a severidade ou os rótulos dele mudam ou quando o interruptor **Enviar lembretes** dele é alterado. Salvar a severidade e os rótulos que ele já tem — todo salvamento do cartão **Detalhes do incidente** os envia — deixa o próximo lembrete dele onde estava. Os alertas funcionam do mesmo jeito.

> [!IMPORTANT]
> **A semântica de ordem não é uniforme.** As regras de agrupamento, as regras de SLA e as Reminder Rules são avaliadas em ordem, e as listas delas são ordenadas arrastando: uma regra nova é adicionada no fim. As regras de plantão não — toda regra que corresponde dispara. Não suponha que um mesmo modelo vale para as nove.

As páginas **Regras de plantão**, **Regras de proprietário**, **Regras de Rótulos** e **Regras de privacidade** têm abas — uma aba **Regras de incidentes** e uma aba **Regras de episódios**, cada uma com sua própria tabela. Configure a aba **Regras de incidentes** a menos que você esteja falando especificamente de episódios. **Regras de agrupamento**, **Regras de runbook**, **Regras de IA**, **Regras de SLA** e **Regras de lembrete** são tabelas únicas.

As regras de proprietário, de rótulos e de privacidade só agem sobre os incidentes e episódios criados depois que a regra existe. Para aplicar uma delas aos incidentes que já existem, use **Executar agora** na linha da regra, na página dela ou nas ações em massa da tabela — veja [Executar regras em recursos existentes](/docs/configuration/run-rules-now). As regras de plantão, de runbook, de IA, de agrupamento, de SLA e de lembrete não podem ser executadas em incidentes existentes.

**Uma regra nova começa ativada.** Criar uma regra não pergunta se ela deve ficar habilitada: ela começa habilitada, exatamente como uma criada pela API ou pelo Terraform, e todo outro interruptor do formulário começa como a API o guardaria — **Notificar proprietários** em uma regra de proprietário vem ativado, por exemplo. Para pausar uma regra sem excluí-la, desative **Habilitado** no formulário de edição dela; a lista mostra uma etiqueta verde **Habilitado** ou cinza **Desabilitado** para cada regra. As regras de agrupamento são a exceção: o formulário de criação delas mostra o interruptor **Habilitado**, já ativado.

**Uma regra só nomeia registros do seu projeto.** Os monitores, rótulos, severidades, políticas de plantão, funções e equipes que uma regra escolhe são os do seu projeto, e as pessoas são os membros dele — os seletores do formulário não oferecem mais nada. As regras salvas pela API, pelo Terraform ou por um workflow seguem a mesma regra: uma regra que nomeia um registro de outro projeto, um registro que não existe, ou alguém que não é membro do projeto é recusada, e o erro nomeia o campo e o id. Editar uma regra verifica só o que a edição acrescenta, então uma regra que nomeia alguém que já saiu do projeto ainda pode ser salva. Quando uma regra é executada, ela só adiciona como proprietárias as equipes do seu próprio projeto e só aciona as políticas de plantão do seu próprio projeto.

### Quando os registros a que uma regra está limitada são excluídos

Uma regra limitada a alguns registros nunca passa a se aplicar a todos porque esses registros são excluídos. Quando o último registro de uma de suas listas é excluído, como seu único monitor, severidade ou rótulo, ou o único runbook, repositório de código ou servidor MCP que uma regra de IA pode usar, o OneUptime desativa a regra na mesma exclusão, seja quem ou o que for que a faça. Uma regra que mantém outro registro na lista mantém seu limite, uma regra salva com a lista vazia de propósito fica como está, e uma condição que nomeia um registro excluído simplesmente deixa de corresponder a ele.

A linha da regra passa a mostrar **Limitada a registros excluídos** ao lado do status: qual lista perdeu quais registros, e quando. O formulário de edição diz o mesmo acima daquilo a que ela se aplica, e o log de auditoria registra a mudança como feita por quem excluiu os registros. Para usar a regra de novo, edite-a para escolher a que ela se aplica e depois ative-a. Ativá-la como está, pela lista ou pela API, é recusado enquanto a lista estiver vazia; pela API, envie a lista na mesma atualização, vazia se a regra deve se aplicar a todos os registros.

Uma regra esvaziada por uma exclusão antes de o OneUptime desativar essas regras fica como está: nada a distingue de uma regra salva vazia de propósito. A exceção é uma regra cuja lista ainda contém registros, todos excluídos, que a atualização desativa e marca da mesma forma. Se você excluiu monitores, rótulos ou severidades a que regras estavam limitadas, revise as regras que se aplicam a todos os registros.

## Regras de rótulos e de proprietário de incidentes

**Incidentes → Regras → Regras de Rótulos** coloca rótulos nos incidentes novos que correspondem, e **Regras de proprietário** adiciona a eles usuários e equipes proprietários. **Alertas → Regras** e **Manutenção programada → Regras** têm as mesmas duas páginas e funcionam do mesmo jeito. Criar uma regra leva duas etapas: **Corresponder**, as condições que um incidente precisa atender, e depois **Rótulos** (ou **Proprietários**), o que a regra adiciona. O **Nome** dela é preenchido a partir do que você escolhe até você digitar um nome próprio, e a **Descrição** opcional (e o **Notificar proprietários** de uma regra de proprietário) espera em **Mais campos**. As regras de rótulos, de proprietário e de privacidade também podem corresponder por **Tipo de monitor**: um incidente corresponde quando um dos monitores dele é desse tipo.

**Uma regra pode herdar.** Em **Rótulos a Adicionar** (ou **Proprietários**), a seção recolhida **Herdar Rótulos** (ou **Herdar Proprietários**) contém seis interruptores que também repassam os rótulos (ou os proprietários) dos monitores, hosts, clusters Kubernetes, hosts Docker, hosts Podman e serviços do incidente. Uma regra que herda pode deixar **Rótulos a Adicionar** vazio, e então recebe o nome daquilo de que herda (_Inherit labels from monitors, hosts_); uma regra nova que nem nomeia nem herda nada não pode ser salva — nem pelo formulário, nem pela API ou pelo Terraform. As regras de episódio, na aba **Regras de episódios**, não têm interruptores de herança. Em uma regra de proprietários de incidentes ou alertas, **Herdar Proprietários** termina com **Equipe do criador**: das equipes listadas ali, cada uma em que está a pessoa que declara o incidente ou cria o alerta também vira proprietária.

Uma regra de proprietários de incidente também pode pertencer a equipes: **Equipes responsáveis**, sob **Mais campos**, diz quem pode editar ou excluir a regra (só os membros dessas equipes e os Administradores do projeto), não quem a regra torna proprietário. Veja [Regras que pertencem a equipes](/docs/permissions/index#regras-que-pertencem-a-equipes).

**Regras antigas que não adicionam nada** — salvas antes de o OneUptime perguntar o que elas adicionam — ainda podem ser renomeadas, desativadas ou excluídas, e a lista marca cada uma com **Não adiciona nada**. [Regras de rótulos e proprietários](/docs/configuration/label-and-owner-rules) explica o formulário passo a passo.

## Regras de agrupamento de incidentes

**Incidentes → Regras → Regras de agrupamento** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) junta incidentes relacionados em um episódio. Quando um banco de dados cai e 20 monitores abrem incidentes em cinco minutos, uma regra pode colocar os 20 em um episódio que sua equipe confirma e resolve de uma vez. **Alertas → Regras → Regras de agrupamento** faz o mesmo para alertas.

**Comece por um modelo.** Um projeto sem regras de agrupamento vê sete regras prontas no lugar da lista vazia; depois que há regras, **Criar a partir de modelo** no cartão abre as mesmas sete. **Adicionar regra** salva uma com um único clique — habilitada, no fim da lista e valendo para todo incidente novo. Edite-a depois como qualquer outra regra.

| Modelo                                           | Agrupa                                                       | Janela de tempo |
| ------------------------------------------------ | ------------------------------------------------------------ | --------------- |
| **Agrupar incidentes do mesmo monitor**          | Um episódio por monitor                                      | 30 minutos      |
| **Agrupar incidentes no mesmo recurso afetado** | Um episódio por recurso afetado, mesmo entre monitores diferentes | 30 minutos      |
| **Agrupar incidentes que acontecem juntos**      | Um episódio compartilhado, qualquer que seja o monitor       | 10 minutos      |
| **Agrupar incidentes de serviços conectados** | Um episódio para serviços que chamam uns aos outros no mapa de serviços | 30 minutos      |
| **Agrupar incidentes por gravidade**             | Um episódio por severidade                                   | 30 minutos      |
| **Agrupar repetições do mesmo incidente**        | Um episódio por título de incidente, ignorando números e maiúsculas | 1 hora   |
| **Consolidar incidentes oscilantes** | Um episódio por monitor com atraso de resolução de 10 minutos e janela de reabertura de 30 minutos | 30 minutos |

**Ou responda a duas perguntas.** **Criar regra personalizada**, ou o botão de criação do cartão, abre um formulário que já começa como uma regra funcionando:

- **Agrupamento** — **Agrupar incidentes por**: **Monitor**, **Recurso afetado**, **Tudo junto**, **Serviços conectados**, **Gravidade**, **Título** ou **Personalizado**. Personalizado acrescenta uma etapa **Agrupar Por** com os sete interruptores por trás das respostas: **Agrupar Por Monitor**, **Agrupar Por Severidade de Incidente**, **Agrupar Por Título de Incidente**, **Agrupar Por Rótulos de Incidente**, **Agrupar Por Rótulos de Monitor**, **Agrupar Por Serviços Conectados** e **Agrupar por recurso afetado**. Os rótulos agrupam pelo conjunto exato deles. **Agrupar apenas incidentes que chegam próximos** vem ativado por padrão: um incidente só entra em um episódio se chegar dentro da janela de tempo do incidente anterior do episódio. Desativado, os incidentes que correspondem continuam entrando no episódio aberto até ele ser resolvido. **Nome** acompanha a resposta até você digitar o seu, e **Habilitado** vem ativado.
- **Quais incidentes** — **Todos os incidentes**, onde uma regra nova começa, agrupa todo incidente novo. **Somente os incidentes que atendem às condições** abre as condições que restringem a regra.

Todo o resto que uma regra pode fazer fica recolhido em **Mais campos**, no fim da etapa **Agrupamento**, em três grupos: **Plantão e propriedade** (as políticas de plantão a executar quando a regra abre um episódio, **Proprietários do episódio**, e as atribuições de funções do episódio), **Ciclo de vida do episódio** (aguardar mais incidentes antes de abrir um episódio — um interruptor com uma contagem — depois reabrir episódios resolvidos recentemente, esperar antes de resolver um episódio e resolver episódios quietos — cada um, um interruptor com seus minutos) e **Detalhes** (a descrição da regra, os modelos de título e de descrição do episódio, a exibição de episódios em páginas de status e os rótulos do episódio). Recolhido, o cabeçalho dele nomeia o que contém, e cada configuração que uma regra usa diz o valor dela — "Políticas de plantão: 2", "Reabrir episódios resolvidos recentemente: 30 minutos" — então editar uma regra nunca esconde o que ela faz. Abri-lo não acrescenta etapa nenhuma: **Criar regra de agrupamento de incidentes** fica em **Quais incidentes**, a última etapa. O formulário de alertas não tem configurações de página de status nem de funções de episódio.

Reabrir episódios resolvidos recentemente é a única forma de um episódio voltar a subir na sua lista de estados. Quando um incidente correspondente chega dentro dos minutos definidos, o OneUptime leva o episódio resolvido de volta ao seu estado de criação e adiciona o incidente a ele. Ninguém mais pode fazer isso: uma mudança de estado de um episódio está sujeita à ordem dos seus estados de incidente exatamente como a de um incidente, seja pelo painel, pelo Slack, pelo Microsoft Teams, pela API ou pelo Terraform (veja [A ordem é uma restrição real](/docs/incidents/states-and-severities#a-ordem-é-uma-restrição-real-não-uma-preferência-de-exibição)). A reabertura também não faz os incidentes do episódio voltarem: os que já estavam resolvidos continuam resolvidos. As regras de agrupamento de alertas reabrem episódios de alertas da mesma forma. Um episódio reaberto executa de novo suas políticas de plantão, como um novo.

**Os incidentes que uma regra adiciona são anunciados juntos.** Os incidentes que uma regra de agrupamento adiciona a um episódio nos 10 segundos depois que um entra são nomeados em uma única entrada do feed do episódio, registrada no momento em que o primeiro deles entrou, e essa entrada é publicada uma só vez no canal do Slack ou do Microsoft Teams do episódio. Uma tempestade de mil incidentes é uma mensagem, não mil. Os incidentes que você mesmo adiciona, ou que são adicionados pela API ou por um workflow, são publicados à medida que você os adiciona. As regras de agrupamento de alertas anunciam da mesma forma os alertas que adicionam.

**Os acionamentos de um episódio novo vêm primeiro.** As regras e os acionamentos dele rodam na hora, no servidor que o abriu. Os canais do Slack e do Microsoft Teams dele e sua mensagem **Episódio criado** rodam depois, em um job em segundo plano, e cada worker roda um número fixo desses jobs por vez (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 por padrão): em uma tempestade, eles esperam sua vez na fila, e os acionamentos nunca esperam nela. Um episódio resolvido antes de seu job rodar não ganha um canal próprio; sua mensagem **Episódio criado** ainda vai para os canais que suas regras indicam. Se esse servidor parar no meio do caminho (um deploy ou uma falha), o job assume cerca de um minuto depois. Ele roda cada etapa que não terminou, e uma política que já acionou não aciona de novo. Os episódios de alertas fazem o mesmo.

**Serviços conectados** agrupa incidentes pelo [mapa de serviços](/docs/telemetry/topology), que o OneUptime desenha a partir dos seus traces. Um incidente entra em um episódio aberto da regra quando um dos seus serviços — os vinculados a ele em **Recursos afetados** e os vinculados aos seus monitores — é, chama ou é chamado por um serviço de um incidente que já está nele, então os incidentes de uma falha que se espalha para quem a chama compartilham um episódio. Conectado quer dizer a uma chamada de distância: dois serviços que só chamam o mesmo banco de dados ou a mesma API externa não estão conectados. Um incidente sem serviço é agrupado pelo seu primeiro monitor. A coluna **Agrupamento** da lista diz "Incidentes de serviços conectados compartilham um episódio". Pela API e pelo Terraform, é `groupByConnectedServices`, também nas regras de agrupamento de alertas.

**Aguardar mais incidentes** mantém um incidente isolado fora dos episódios. Fica desativado até você ativá-lo, e então pergunta quantos: **Abrir um episódio quando 3 incidentes correspondentes estiverem em andamento**, de 2 a 100. Enquanto estiver ativado, um incidente que não encontra nenhum episódio aberto do seu grupo para entrar, nem um resolvido para reabrir, não abre um episódio: ele aguarda sozinho e só aciona as suas próprias políticas de plantão, como um incidente ao qual nenhuma regra corresponde. Assim que esse número de incidentes do grupo estiver em andamento, contando o que acaba de chegar, a regra abre um único episódio com cada incidente que aguardava e o que chegou por último. O episódio assume o título, o monitor e a gravidade do primeiro deles e sobe para o mais grave, e os incidentes seguintes entram nele normalmente. Só contam os incidentes que ainda estão em andamento, então um monitor que fica falhando e se recuperando nunca abre um episódio sozinho, e enquanto **Agrupar apenas incidentes que chegam próximos** estiver ativado, eles também precisam ter chegado dentro da janela dele uns em relação aos outros. Combine-o com **Tudo junto** para abrir um episódio só para uma queda que dispara vários monitores ao mesmo tempo. Ele funciona com qualquer resposta a **Agrupar incidentes por**: com **Título**, um problema ganha um episódio assim que ocorre de novo enquanto o primeiro ainda está aberto. A coluna **Agrupamento** da lista diz «Abre um episódio quando 3 incidentes correspondentes estão em andamento». Pela API e pelo Terraform, são `enableMinimumIncidentCount` e `minimumIncidentCount`, e `enableMinimumAlertCount` e `minimumAlertCount` em uma regra de agrupamento de alertas.

> [!WARNING]
> Um incidente que aguarda só aciona as suas próprias políticas de plantão. Se as **Políticas de plantão** da regra forem as únicas que acionam alguém para esses incidentes, um incidente isolado não aciona ninguém até que haja incidentes suficientes em andamento.

A coluna **Agrupamento** da lista diz o que cada regra faz — «Um episódio por monitor», «Novos incidentes entram enquanto chegarem em até 30 minutos após o anterior» — com uma observação para cada configuração de ciclo de vida ativada, para as políticas de plantão que ela executa e para a exibição de episódios em páginas de status. **Critérios de Correspondência** mostra a quais incidentes ela se aplica, e **Status** se ela está ativada.

**Proprietários do episódio** é um único seletor para pessoas e equipes, aberto com **Adicionar proprietário**. Cada um que você escolhe vira proprietário de todo episódio que a regra abre: listado na página **Proprietários** do episódio e notificado como qualquer outro proprietário. Eles são adicionados antes de o Slack e o Microsoft Teams ficarem sabendo do episódio, então uma regra de notificação que pergunta quem é o proprietário de um episódio publica a mensagem de criação dele. Só as equipes e os membros do seu projeto podem ser escolhidos, e a API recusa uma regra que nomeia uma equipe de outro projeto ou alguém que não é membro. Quem sai do projeto depois é pulado, e quem tem um convite ainda pendente vira proprietário dos episódios abertos depois que entra. Os proprietários valem para os episódios que a regra abre depois que você salva; os episódios que ela abriu antes mantêm os proprietários que têm.

:::details Regras salvas com um responsável padrão
As regras salvas antes de o formulário perguntar pelos proprietários ainda podem ter uma equipe e um usuário padrão, que o formulário antes pedia como Default Assign To Team e Default Assign To User. Nada no OneUptime mostrava esse responsável padrão, então ele não tornava ninguém responsável. Editar uma regra assim avisa isso no cabeçalho recolhido de **Mais campos** — **Responsável padrão**, e uma frase abaixo pedindo que você resolva a questão — e abrir o recolhimento mostra, em **Proprietários do episódio**, uma linha **Responsável padrão** que os nomeia: **Adicionar como proprietários** os torna proprietários dos episódios que a regra abrir a partir daí, e **Remover** descarta a configuração antiga. Qualquer um dos dois vale quando você salva. Até alguém fazer isso, a regra a mantém: a API ainda a devolve como `defaultAssignToUser` e `defaultAssignToTeam`, e cada episódio novo ainda a leva como `assignedToUser` e `assignedToTeam` enquanto ela nomear um membro e uma das equipes do seu projeto, mas ela não torna ninguém proprietário nem envia notificação a ninguém.
:::

## Regras de plantão de incidente

**Incidentes → Regras → Regras de plantão** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) é onde você torna o acionamento automático. O cartão, **Regras de plantão de incidente**, diz o que elas fazem: acionar políticas de plantão automaticamente para incidentes que corresponderem, para responder ou como observadores mantidos informados. A página tem duas abas: **Regras de incidentes** e **Regras de episódios**.

O formulário de criação tem duas etapas:

:::steps
1. **Corresponder** — **Todos os incidentes**, onde uma regra nova começa, ou **Somente os incidentes que atendem às condições**, que abre as condições da regra. Cada condição escolhe um critério — **Monitores**, **Severidades dos incidentes**, **Rótulos de incidentes**, **Rótulos do Monitor**, **Título do Incidente**, **Descrição do incidente**, **Nome do Monitor** ou **Descrição do Monitor** — um operador e um valor, e se lê como uma frase: «Se **Título do Incidente** contém `database`», «E **Rótulos do Monitor** tem algum de _Production_».
2. **Políticas de plantão** — as políticas que esta regra aciona, e o **Nome** da regra, preenchido a partir delas ("Acionar Platform on-call") até você digitar um próprio; a **Descrição** fica em **Mais campos**. A regra começa habilitada; o formulário de edição dela acrescenta o interruptor **Habilitado**, e a lista mostra uma etiqueta verde **Habilitado** ou cinza **Desabilitado** por regra.
:::

Uma regra aciona assim que um incidente corresponde a ela. Para que ela aguarde o horário comercial, responda **Quando esta regra deve acionar?** em **Mais campos** com **Somente em horário comercial**. O **Horário comercial** começa de segunda a sexta, das 09:00 às 17:00, no seu próprio fuso horário: escolha outros dias, outra **Hora de início** ou **Horário de término**, ou outro **Fuso horário**, e uma frase abaixo da opção diz o que vai acontecer. Na lista, a regra mostra o horário abaixo do nome. Um incidente que corresponde fora desse horário recebe uma execução que aguarda, como **Aguardando**, e não aciona ninguém; quando o horário começa, a política aciona sua primeira regra de escalonamento e escala como de costume. Se o incidente for confirmado ou resolvido antes, ninguém é acionado. Se o incidente mudar enquanto aguarda e passar a corresponder a uma regra que aciona imediatamente, por exemplo porque sua gravidade foi elevada, a execução começa a acionar na hora, e o feed do incidente diz por quê.

O horário comercial também pode deixar de fora os feriados de uma equipe: escolha um calendário de feriados em **Feriados**, abaixo do horário (veja [Agendamentos de plantão](/docs/on-call/schedules)), e um incidente que corresponde em um dos feriados dele aguarda o próximo dia útil. Com um horário comercial de segunda a sexta, das 08:00 às 16:00, em Europe/Copenhagen e um calendário com 25 de dezembro, um incidente às 17:00 de quinta-feira, 24 de dezembro, aciona às 08:00 de segunda-feira, 28 de dezembro. Na lista, a regra diz abaixo do nome que não aciona nos feriados. Pela API, o calendário é o `workingHoursHolidayCalendarId` da regra.

O horário comercial escrito com a API, o Terraform ou o servidor MCP fica nos dias que nomeia: os `startTime` e `endTime` de cada janela semanal devem cair em seus `startDay` e `endDay` no `workingHoursTimezone` da regra, ou a escrita é recusada com um `400` que nomeia a janela e dá um horário no dia nomeado para enviar. Um dia omitido é preenchido a partir do seu horário, e um novo `workingHoursTimezone` escrito sem o horário o mantém no seu relógio, como faz o formulário. A atualização do OneUptime moveu cada janela guardada cujos horários caíam em um dia diferente do que nomeava, e em nenhum fuso horário nesse dia, para o dia que nomeia, no mesmo horário do dia, e anotou isso no feed de cada política de plantão que a regra aciona. Uma janela que um fuso horário podia explicar foi deixada como estava, acionando como antes: a regra mostra **Horário comercial a verificar** abaixo do nome, e o formulário da regra diz como a janela foi salva. Escolha os dias que você quer e depois salve a regra. O mesmo vale para as regras de alertas, de episódios de alertas e de episódios de incidente.

Uma regra aciona as pessoas das suas políticas para que respondam: confirmar o acionamento confirma o incidente. Para manter uma equipe informada enquanto outra responde, como uma equipe de supervisão avisada de cada incidente crítico, responda **Acionar as pessoas destas políticas como** em **Mais campos** com **Observadores**. O acionamento delas diz que são observadoras, e confirmá-lo só diz que o viram: o incidente não é confirmado, o acionamento de mais ninguém para, e ninguém se torna Comandante do incidente. O acionamento delas continua até que uma delas responda ou o incidente seja resolvido, e uma regra do Slack ou do Microsoft Teams que convida os responsáveis de plantão para o canal do incidente as deixa de fora. Na lista, a regra diz abaixo do nome que aciona como observadores. Uma política que uma regra correspondente aciona para responder e outra como observadores aciona para responder.

As regras são executadas quando um incidente é declarado, e de novo sempre que sua gravidade ou seus rótulos mudam enquanto ele está aberto. Quando sua gravidade é elevada a um nível com que uma regra corresponde, ou ele recebe um rótulo com que uma corresponde, as políticas dessa regra acionam na hora, para responder ou como observadores, e o feed do incidente diz que a regra agora corresponde a ele, e por quê. Uma política que já acionou sobre o incidente não aciona de novo, a menos que tenha acionado como observadores e agora seja chamada a responder. Nada é desfeito quando o incidente deixa de corresponder, e mudar o título, a descrição ou o monitor não executa as regras de novo.

Uma regra pode pertencer a equipes. **Equipes responsáveis**, sob **Mais campos**, reserva a regra às equipes que você escolher: só os membros delas e os Administradores do projeto podem editá-la ou excluí-la, e todos os outros que veem as regras a veem como somente leitura. Uma regra que não pertence a nenhuma equipe pode ser alterada por todos que podem editar regras de plantão, e as regras de episódio também podem pertencer a equipes. Veja [Regras que pertencem a equipes](/docs/permissions/index#regras-que-pertencem-a-equipes).

### Como a correspondência é resolvida

As regras que a própria página traz valem a pena ser internalizadas:

- Com duas ou mais condições, você escolhe **Corresponder a todas** (toda condição precisa ser verdadeira) ou **Corresponder a qualquer** (uma basta). Uma regra sem condições corresponde a todo incidente.
- Um critério de lista — **Monitores**, **Severidades dos incidentes**, **Rótulos de incidentes**, **Rótulos do Monitor** — usa **Tem algum de**, **Tem todos os** ou **Não tem nenhum de** os valores que você escolher.
- Um critério de texto — o título e a descrição do incidente, os nomes e as descrições dos monitores dele — usa **Contém**, **Não contém**, **Igual a**, **Diferente de**, **Começa com** ou **Termina com**, sem diferenciar maiúsculas e minúsculas, ou **Corresponde ao padrão** / **Não corresponde ao padrão** para uma expressão regular sem diferenciar maiúsculas e minúsculas ou um curinga `*`. Uma condição de texto nova começa em **Contém**.
- **Todas as regras que correspondem disparam.** Não há prioridade nem curto-circuito.
- O conjunto de políticas que de fato é executado é a união das políticas de toda regra que corresponde, mais qualquer política anexada ao incidente manualmente ou por um modelo, sem duplicatas, para que cada política seja executada no máximo uma vez. Quando duas regras que correspondem acionam a mesma política, ela aciona assim que qualquer uma delas permitir: imediatamente vence o horário comercial.

> [!NOTE]
> A severidade é um critério de correspondência aqui e em nenhum outro lugar. Uma severidade de incidente não tem campo de plantão — escolher «Incidente crítico» não aciona, por si só, ninguém. Se você quer que a severidade conduza o acionamento, escreva uma regra de plantão que corresponda a ela.

## Anexar políticas de plantão diretamente

As regras não são o único caminho. Todo incidente tem uma lista própria de políticas de plantão, que aparece como o campo **Política de plantão** na etapa **Plantão e funções** do assistente de declaração e na etapa **Plantão** de um modelo de incidente. A descrição dele diz quando elas são acionadas: assim que o incidente é declarado.

Quando um incidente é criado, o OneUptime executa as regras de rótulos, depois as regras de plantão (que mesclam as políticas correspondentes delas na lista do incidente), depois as regras de runbook — e, se a lista resultante não estiver vazia, toda política nela é executada. As execuções rodam em paralelo e são concluídas de forma independente, então a falha de uma política não interrompe as outras. Cada execução é marcada com o incidente que a disparou e com o tipo de evento de notificação de incidente criado.

Para ver o que aconteceu, abra o incidente e escolha **Execuções de plantão** no menu lateral dele (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Conduzir incidentes a partir de workflows

Os gatilhos de workflow para incidentes não são escritos à mão — o OneUptime os gera a partir dos modelos de dados, então todo modelo da família de incidentes recebe os componentes **Ao criar: X**, **Ao atualizar: X**, **Ao criar ou atualizar: X** e **Ao excluir: X**, com o nome singular do modelo. Os principais são **Ao criar: Incidente**, **Ao atualizar: Incidente**, **Ao criar ou atualizar: Incidente** e **Ao excluir: Incidente**. Você os encontra no painel **Adicionar gatilho** em `/dashboard/{projectId}/workflows`, em **Recursos do OneUptime** → **Incidente**; os dois primeiros também ficam em **Populares**.

A mesma geração dá a você gatilhos para a própria configuração: **Ao criar: Estado do incidente**, **Ao atualizar: Severidade do incidente**, **Ao criar: Modelo de incidente**, **Ao criar: Modelo de nota de incidente**, **Ao criar: Linha do tempo de estado do incidente**, **Ao criar: Nota pública do incidente**, **Ao criar: Nota interna do incidente**, **Ao criar: Regra de plantão de incidentes**, **Ao criar: Função no incidente**, **Ao criar: Membro de incidentes** e mais. Cada modelo também recebe os componentes de ação correspondentes — **Encontrar: Incidente (um registro)**, **Criar: Incidente (um registro)**, **Atualizar: Incidente (um registro)**, **Excluir: Incidente (um registro)** e os equivalentes para muitas linhas — então um gatilho e uma ação com nomes parecidos ficam lado a lado na mesma categoria. **Ao criar: Incidente** inicia um workflow; **Criar: Incidente (um registro)** abre um incidente.

Alguns detalhes que importam quando você os conecta:

- **Ao atualizar: X** aceita um argumento opcional **Campos a observar** que restringe o gatilho a atualizações que mudam campos específicos, seja qual for o novo valor: um interruptor desativado ou um campo apagado também conta. Um campo salvo com o valor que já tem não é uma mudança, então um formulário de edição que o envia de volta a cada salvamento não desperta o workflow. Deixe-o vazio para disparar a cada mudança. Se uma atualização chegar sem registro de quais campos mudaram, o filtro é pulado e o workflow roda mesmo assim.
- **Ao criar ou atualizar: X** roda uma vez para cada registro novo e uma vez para cada atualização que o próprio **Campos a observar** deixa passar, então um só workflow cobre os dois casos. Além do registro, repassa `what-happened`: `created` ou `updated`.
- **Ao criar: X**, **Ao atualizar: X** e **Ao criar ou atualizar: X** aceitam um argumento obrigatório **Campos a repassar**; **Ao excluir: X** não aceita argumentos.
- Os quatro expõem uma única porta de saída **Sucesso**, e cada um aceita um argumento de ID para que você possa executar o workflow manualmente em um registro.
- Os nomes vêm do nome singular do modelo, não do nome da tabela — é por isso que você vê **Ao criar: Equipe proprietária do incidente** e **Ao criar: Usuário proprietário do incidente** em vez de nomes com cara de tabela.
- Não há gatilhos para as definições de campos personalizados de incidente. Esse modelo é o único membro da família de incidentes com os workflows desativados.

Para construir o resto do workflow, veja [Criar um workflow](/docs/workflows/authoring) e [Variáveis de workflow](/docs/workflows/variables).

## Onde ler em seguida

:::cards
- [Declarar um incidente](/docs/incidents/declaring-incidents): Onde modelos, campos personalizados e funções aparecem quando você declara.
- [Estados e severidades de incidentes](/docs/incidents/states-and-severities): As páginas de configurações de estados e severidades, e o que os indicadores fazem.
- [Alertas vinculados](/docs/incidents/linked-alerts): O que os interruptores de alertas vinculados fazem com os alertas de um incidente.
- [Visão geral dos workflows](/docs/workflows/index): Automatize em cima dos gatilhos de incidente.
:::
