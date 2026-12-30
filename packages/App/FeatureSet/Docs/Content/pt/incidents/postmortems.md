# Post-mortems

Um post-mortem é o relatório depois de um incidente: o que aconteceu, por quê, quanto custou aos seus usuários e o que muda agora. No OneUptime você o escreve no próprio incidente. A sua equipe o escreve em conjunto: todos que estão com ele aberto veem cada edição enquanto ela é digitada, e podem comentar o texto dele e mencionar as pessoas de que ele precisa. Ele pode começar a partir do seu próprio modelo ou de um rascunho do OneUptime AI, e pode ser publicado na sua página de status como a atualização final do incidente. Cada post-mortem também tem um status, e **Incidentes → Post-mortems** lista o post-mortem de cada incidente, para você ver quais ainda estão pendentes.

:::cards
- [Escrever um post-mortem](#escrever-um-post-mortem): Na página Post-mortem do incidente, em conjunto e em tempo real.
- [Comentar e mencionar pessoas](#comentar-e-mencionar-pessoas): Discutir o texto dele e chamar as pessoas de que ele precisa.
- [Histórico de versões](#histórico-de-versões): Todas as versões anteriores, para comparar e restaurar.
- [Começar com um modelo ou um rascunho da IA](#começar-com-um-modelo-ou-um-rascunho-da-ia): O seu roteiro, ou um que o OneUptime AI preenche.
- [Publicá-lo na sua página de status](#publicá-lo-na-sua-página-de-status): Mostrá-lo aos clientes e avisar os assinantes uma vez.
- [Acompanhar em que ponto está cada post-mortem](#acompanhar-em-que-ponto-está-cada-post-mortem): Não iniciado, Rascunho, Concluído ou um status seu.
- [Ver todos os post-mortems](#ver-todos-os-post-mortems): Filtrar por proprietário, gravidade e status para achar os que ainda estão pendentes.
- [Acompanhar as ações do post-mortem](#acompanhar-as-ações-do-post-mortem): O que a equipe vai fazer, quem é o proprietário de cada uma e no que ela se transformou.
- [Post-mortems de episódios](#post-mortems-de-episódios): Um único relatório para um grupo de incidentes.
:::

## Como um post-mortem é montado

Um post-mortem tem três partes, todas no incidente: o que ele diz, que a sua equipe escreve em conjunto e o OneUptime guarda como a nota de post-mortem do incidente, em Markdown; os anexos dele, como capturas de tela e relatórios; e se ele está na sua página de status. Elas ficam na página **Post-mortem** do incidente, em **Investigação** no menu lateral dele. O que ele diz fica no cartão **Post-mortem**, com os comentários e as versões anteriores dele; os anexos e a página de status ficam no cartão **Publicação**, abaixo dele. Um post-mortem também tem um status, que diz até onde ele chegou, e proprietários: os do incidente.

```mermaid title="De um incidente resolvido a um post-mortem publicado"
flowchart TB
    R["O incidente é resolvido"] --> A["O OneUptime AI o redige,<br/>se os rascunhos<br/>estiverem ativados"]
    R --> W["Ou você o inicia: em<br/>branco, modelo ou IA"]
    A --> E["Sua equipe o escreve<br/>em conjunto"]
    W --> E
    E --> P{"Publicar na<br/>página de status?"}
    P -->|"Sim"| S["A página de status<br/>o exibe"]
    S --> N["Os assinantes são<br/>avisados uma vez"]
    P -->|"Não"| K["Fica com a sua equipe"]
```

## Escrever um post-mortem

:::steps
### Abrir o post-mortem

Abra o incidente e clique em **Post-mortem**, em **Investigação** no menu lateral dele. O cartão **Post-mortem** mostra o **Status** e os **Proprietários** do post-mortem e, abaixo deles, os fatos com base nos quais ele é escrito, lidos do incidente: a **Gravidade**, quando ele começou (**Iniciada**), o **Tempo até a confirmação** e o **Tempo até a resolução**. Enquanto o incidente ainda está aberto, esses fatos também mostram quanto tempo ele durou até agora (**Durou**). Depois que o incidente é resolvido, eles só mostram **Durou** se ele foi reaberto e resolvido de novo, porque, caso contrário, a duração é igual ao tempo até a resolução. **Adicionar proprietários**, ao lado dos proprietários, torna ali mesmo uma pessoa ou equipe do seu projeto proprietária do incidente.

### Começar a escrever

Clique no post-mortem, abaixo dos fatos, e digite. Selecione palavras para formatá-las: um menu acima delas, ou abaixo delas em uma tela sensível ao toque, oferece **Negrito**, **Itálico**, **Tachado**, **Código** e **Link**. Títulos, listas, listas de tarefas, tabelas e citações são blocos. Digite `/` para adicionar um bloco: **Linha do tempo do incidente** insere as mudanças de estado e as notas do incidente em uma tabela, da mais antiga para a mais recente, e **Seções do post-mortem**, as seções que um post-mortem responde, do resumo às lições aprendidas, cada uma com uma linha que diz o que vai nela. Enquanto o post-mortem está vazio, **Começar com**, abaixo dele, oferece o mesmo, além de um modelo ou um rascunho do OneUptime AI: veja [Começar com um modelo ou um rascunho da IA](#começar-com-um-modelo-ou-um-rascunho-da-ia).

Para seguir um link, clique nele: um cartão abaixo dele mostra para onde ele leva, e um clique no endereço o abre em uma nova aba. Ao lado do endereço, **Editar link** muda para onde ele leva e **Remover link** deixa suas palavras como texto simples. Ctrl+clique (⌘+clique em um Mac) ou um clique com o botão do meio abre um link na hora, assim como Alt+Enter (⌥↵ em um Mac) com o cursor dentro do link. Quem só pode ler o post-mortem abre um link com um clique.

### Escrever em conjunto

Todos que estão com o post-mortem aberto podem escrevê-lo ao mesmo tempo: cada edição aparece para os outros enquanto é digitada, com o cursor e o nome de quem escreve. O cabeçalho do cartão mostra quem mais está com ele aberto, e se as suas edições foram guardadas: **Salvando…** e depois **Salvo**.

### Adicionar imagens

Cole uma captura de tela no lugar dela ou arraste imagens do seu computador até lá. Você também pode digitar `/` e escolher **Enviar imagem**. Uma imagem pode ter até 10 MB. Os outros a veem alguns segundos depois do envio. Clique em uma imagem para mudar o tamanho dela ou retirá-la.

Todos que podem ler o post-mortem veem as imagens dele: a sua equipe e, quando o post-mortem está publicado lá, os visitantes da sua página de status.

### Anexar arquivos

Relatórios, linhas do tempo e outros arquivos vão no cartão **Publicação**, abaixo do post-mortem: clique em **Editar publicação**, adicione-os em **Anexos da análise pós-incidente** e clique em **Salvar alterações**.
:::

Não há botão de salvar: cada edição é guardada enquanto é digitada. A nota de post-mortem do incidente acompanha o texto três segundos depois que a digitação para, e pelo menos a cada 20 segundos enquanto ela continua, para que a página de status, o OneUptime AI e a API leiam o que a sua equipe escreveu. As primeiras palavras movem o status do post-mortem de **Não iniciado** para **Rascunho**: veja [Como um post-mortem avança](#como-um-post-mortem-avança).

Uma sessão de edição termina quando ninguém edita o post-mortem por dois minutos. Uma sessão que o alterou é registrada uma vez no feed do incidente, com o post-mortem como ele está nesse momento, e é publicada no canal do Slack ou do Microsoft Teams do incidente se ele tiver um. Ela também é guardada como uma versão: veja [Histórico de versões](#histórico-de-versões). Enquanto o post-mortem não estiver publicado, nenhum assinante da página de status fica sabendo dele. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Escrever um post-mortem exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão Edit Incident. Quem pode ler o incidente pode ler o post-mortem dele. Quem não pode escrevê-lo vê **Somente leitura** no cabeçalho do cartão, e o post-mortem como está escrito.

Para escrever sem mais nada na tela, clique em **Tela cheia**, o botão quadrado ao lado de **⋯** no cabeçalho do cartão, ou no menu **⋯**. O post-mortem passa então a ocupar a janela, sob uma barra que nomeia o incidente e mantém à vista quem mais está com ele aberto, se as suas edições foram guardadas, os comentários e o menu **⋯**. Em uma tela larga, os comentários ficam ao lado do post-mortem e rolam com ele. Nada é aberto de novo na entrada nem na saída: as palavras que você estava lendo ficam onde estavam, e também um comentário que você estava escrevendo. **Sair da tela cheia**, ou Esc, o traz de volta à página; um Esc que fecha um menu, uma caixa de diálogo ou a lista `/` faz só isso. Quem pode ler o post-mortem pode lê-lo em tela cheia.

## Comentar e mencionar pessoas

Discuta o post-mortem onde ele é escrito. **Comentários**, ao lado do post-mortem em uma tela larga e abaixo dele nas demais, lista as discussões abertas: primeiro as que estão sobre trechos do post-mortem, na ordem em que os trechos aparecem, e depois as que estão sobre o post-mortem inteiro. Esse painel aparece enquanto houver discussões abertas, e o botão no cabeçalho do cartão que as conta, **Mostrar comentários** ou **Ocultar comentários**, o mostra e o oculta.

Ao lado de um post-mortem longo, os comentários rolam conforme você lê: as discussões sobre o texto que está na tela ficam à vista, com uma linha na borda. Se você rolar os comentários ou abrir uma discussão, eles ficam onde estão até você rolar o post-mortem de novo; uma resposta que você está escrevendo continua à vista até você publicá-la. **3 discussões acima** e **4 discussões abaixo**, acima e abaixo da lista, contam as discussões abertas que não estão à vista, e um clique leva até elas.

- Para comentar algumas palavras, selecione-as e clique em **Comentário** no menu acima delas. As palavras ficam destacadas enquanto a discussão está aberta: clique nelas para abrir a discussão, ou clique na discussão para encontrá-las: elas aparecem na tela e se iluminam por um instante.
- Para comentar o post-mortem inteiro, clique em **Comentar o post-mortem**, o botão + no topo de **Comentários**. Em um post-mortem que ninguém comentou ainda, **Mostrar comentários** abre **Comentários** com a caixa de texto para o primeiro comentário.
- Com **Resposta**, abaixo de uma discussão, você responde a ela, e **Resolver**, a marca de seleção no primeiro comentário dela, a encerra. **Mostrar discussões resolvidas** lista as encerradas, cada uma com quem a resolveu, e **Reabrir**, onde ficava **Resolver**, abre uma de novo.
- No menu **⋯** de um comentário, o autor pode **Editar** o comentário, e o autor, um Proprietário do projeto ou um Administrador do projeto pode **Excluir** o comentário. Excluir o comentário que inicia uma discussão exclui também as respostas dele.

Para mencionar alguém, digite `@` e parte do nome da pessoa, no post-mortem ou em um comentário, e escolha-a entre as pessoas do projeto. Ela é avisada por e-mail e push, com as palavras em torno da menção e um link para o post-mortem, a menos que mude a configuração **Mencionado em um post-mortem** em **Configurações do usuário → Configurações de notificação**, na aba **Incidentes**.

- Um comentário avisa as pessoas que menciona em até um minuto, cada uma delas uma única vez, mesmo que seja editado depois.
- O post-mortem as avisa quando a sessão de edição dele termina, então um nome digitado e apagado em seguida não avisa ninguém, e quem ele já mencionou antes não é avisado de novo. The message names the person who mentioned them, even when others edited the postmortem after them.
- Só são avisados os membros do projeto que podem ler o incidente, nunca a pessoa que fez a menção.

Comentar exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão correspondente sobre comentários de post-mortem: Create Postmortem Comment para comentar e responder, Edit Postmortem Comment para editar os seus próprios comentários e resolver ou reabrir discussões, e Delete Postmortem Comment para excluir os seus. Ler os comentários exige o mesmo que ler o incidente. Assim como o incidente, os comentários de um incidente privado só são visíveis para seus usuários proprietários, os membros das suas equipes proprietárias, os Administradores do projeto e os Proprietários do projeto.

## Histórico de versões

**Histórico de versões**, no menu **⋯** do cartão **Post-mortem**, lista as versões anteriores do post-mortem, da mais recente para a mais antiga:

- uma cada vez que termina uma sessão de edição que o alterou, identificada pelo momento em que terminou e por quem o editou por último;
- uma marcada como **Antes de ser substituído** cada vez que um modelo, um rascunho da IA ou uma restauração substituiu o que ele dizia;
- as que a sua equipe salvou. Para salvar uma, digite um nome acima de **Salvar versão**, como **Enviado ao cliente**, e clique no botão: a versão guarda o post-mortem como ele está agora.

Clique em uma versão para lê-la: **Alterações desde então** mostra as linhas adicionadas e removidas desde então, e **Como estava** mostra a versão como ela era. **Restaurar esta versão** faz o post-mortem voltar a dizer o que dizia, para todos que o estão escrevendo. O que ele dizia logo antes é guardado primeiro como uma versão, então uma restauração também pode ser desfeita.

Para levar o post-mortem para outro lugar, abra o mesmo menu **⋯**: **Copiar como Markdown** o copia como ele está agora, **Baixar Markdown** o salva como um arquivo com o nome do incidente, como `incident-42-postmortem.md`, e **Imprimir ou salvar como PDF** abre a caixa de diálogo de impressão do seu navegador, onde você pode imprimi-lo ou salvá-lo como PDF. Só o post-mortem é impresso: o nome do incidente e os fatos a partir dos quais ele é escrito, depois o que ele diz, sem os comentários. Imprimir a página pelo navegador, com Ctrl+P (⌘P em um Mac), imprime o mesmo. Quem pode ler o post-mortem pode fazer as três coisas.

Salvar uma versão exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão Create Postmortem Version, e restaurar uma exige também poder escrever o post-mortem. Ler as versões exige o mesmo que ler o incidente. Uma versão nunca muda, e só os Proprietários do projeto e os Administradores do projeto podem excluir uma, pela API.

## Começar com um modelo ou um rascunho da IA

**Aplicar modelo** e **Generate with AI** preenchem o post-mortem para você. Eles ficam no menu **⋯** do cartão **Post-mortem**, e em **Começar com**, abaixo do post-mortem, enquanto ele está vazio: **Aplicar modelo** assim que o projeto tiver um modelo de post-mortem, e **Generate with AI** enquanto a IA estiver ligada para o projeto. Um post-mortem vazio recebe o modelo ou o rascunho na hora, para todos que o estão escrevendo: leia-o e altere-o como faria com o seu próprio texto. Um já escrito pergunta antes, com **Substituir o post-mortem?**: **Substituir** substitui o que ele diz para todos que o estão escrevendo, e guarda o que ele dizia no histórico de versões dele, marcado como **Antes de ser substituído**, para que você possa restaurá-lo. Veja [Histórico de versões](#histórico-de-versões).

### Aplicar um modelo

**Aplicar modelo** aparece assim que o projeto tem um modelo de post-mortem. Os modelos são criados em **Incidentes → Configurações → Modelos e notas → Modelos de post-mortem**: veja [Modelos de post-mortem](/docs/incidents/settings#modelos-de-post-mortem). No OneUptime Cloud, os modelos exigem o plano Growth.

Clique em **Aplicar modelo**, escolha um em **Selecionar Modelo** no diálogo **Aplicar modelo de post-mortem** e clique em **Aplicar modelo**. Um projeto com um único modelo já o traz selecionado.

### Gerá-lo com IA

Clique em **Generate with AI**. O diálogo **Gerar post-mortem com IA** oferece um roteiro em **Selecionar Modelo**: **Standard Postmortem**, **Detailed Technical Postmortem** ou **Brief Postmortem**, e depois os seus próprios modelos de post-mortem. **Template Preview** mostra o roteiro, e você pode alterá-lo antes de gerar.

Clique em **Generate with AI** no final do diálogo. O OneUptime AI lê o incidente (a descrição, a causa raiz e a correção, a linha do tempo de estados, as notas públicas e privadas, as mensagens do canal do Slack ou do Microsoft Teams dele, e o que foi dito nas [chamadas dele](/docs/workspace-connections/video-calls#transcrições-de-chamadas)) e escreve o post-mortem no seu roteiro. Ele entra no post-mortem do mesmo jeito que um modelo.

Gerar exige que a IA esteja ligada para o projeto, em **Configurações do projeto → IA → Recursos de IA**, e um provedor de LLM: veja [Provedores de LLM](/docs/ai/llm-provider). Também exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão Edit Incident: quem pode escrever o post-mortem também pode gerá-lo.

### Deixar o OneUptime AI redigi-lo quando um incidente é resolvido

Com **Redigir um post-mortem quando um incidente é resolvido** ligado, o OneUptime AI redige o post-mortem sempre que um incidente é resolvido, salva-o como nota e o publica no feed do incidente para a sua equipe revisar. A chave fica em **Incidentes → IA → Configurações**, e vem ligada em projetos novos.

- Ele nunca substitui uma nota que já foi escrita.
- Ele nunca escreve em um post-mortem já publicado, onde o rascunho chegaria à página de status sem revisão.
- Se a sua equipe escreve ou publica o post-mortem enquanto o rascunho é preparado, o post-mortem fica como está. O rascunho é guardado no [histórico de versões](#histórico-de-versões) como **Draft by OneUptime AI**, para ler ou restaurar, e o feed do incidente diz isso.
- Ele exige que a IA esteja ligada para o projeto, e para pelo resto do dia assim que o projeto atinge os seus limites diários de IA. Veja [Post-mortem automático](/docs/ai/ai-sre#post-mortem-automático).
- Quando a transcrição da chamada do incidente ainda está a caminho no momento em que o incidente é resolvido, ele espera até que o OneUptime AI a leia, para que o rascunho inclua o que foi dito na chamada: até seis horas enquanto o provedor prepara a transcrição. Veja [Gravar e transcrever todas as chamadas](/docs/workspace-connections/video-calls#gravar-e-transcrever-todas-as-chamadas).

#### Escolher quais incidentes recebem um rascunho, e o modelo dele

Sem regras, cada incidente resolvido recebe um rascunho, na estrutura padrão do OneUptime AI. As **Regras de post-mortem**, em **Mais configurações** na mesma página, mudam isso:

- Uma regra corresponde a **Todos os incidentes**, ou a **Somente os incidentes que atendem às condições** sobre monitores, severidades, labels, labels de monitor, título e descrição, como faz uma regra de IA.
- Os **Modelos** dela são os modelos de post-mortem que o rascunho pode seguir. Sem nenhum, o rascunho segue a estrutura padrão; com um, esse modelo; com vários, o que o OneUptime AI considera mais adequado ao incidente. A publicação do rascunho no feed cita o modelo que ele seguiu.
- O **Provedor LLM** dela, em **Mais campos**, é o provedor com que o OneUptime AI escreve o rascunho e escolhe o modelo dele. Sem nenhum escolhido, é o provedor padrão do projeto, senão o global. A publicação do rascunho no feed cita o provedor que uma regra escolheu, ou o que foi usado no lugar dele e por quê. Veja [Qual provedor LLM uma regra usa](/docs/ai/ai-sre#qual-provedor-llm-uma-regra-usa).
- Decide a primeira regra habilitada que corresponde ao incidente, a partir do topo da lista: arraste uma regra para mudar a posição dela. Um incidente ao qual nenhuma regra corresponde não recebe rascunho, e nenhum incidente recebe enquanto as regras não puderem ser lidas.
- **Redigir um post-mortem quando um incidente é resolvido** continua sendo a única chave que desliga os rascunhos. As regras decidem só os rascunhos que o OneUptime AI escreve por conta própria: **Generate with AI** oferece todas as estruturas, digam elas o que disserem.
- Criar, editar e reordenar regras exige o papel Proprietário do projeto ou Administrador do projeto. No OneUptime Cloud, os modelos exigem o plano Growth: abaixo dele, as regras continuam decidindo quais incidentes recebem um rascunho, e cada rascunho segue a estrutura padrão.

## Publicá-lo na sua página de status

Um post-mortem publicado é a atualização final do incidente para os seus clientes: a página de status exibe a nota, em destaque na linha do tempo do incidente, com os anexos para baixar. Enquanto ele estiver publicado, o que a sua equipe escreve também chega à página de status, alguns segundos depois que a digitação para.

:::steps
### Clicar em Editar publicação

No cartão **Publicação**, abaixo do post-mortem, clique em **Editar publicação**. O diálogo pergunta tudo em uma única página: **Anexos da análise pós-incidente** e depois **Publicar na Página de status**, que começa desligado, então o post-mortem fica com a sua equipe.

### Ligar Publicar na Página de status

Ligue **Publicar na Página de status**. Aparecem mais dois campos: **Notificar assinantes**, que vem ligado, e **Análise pós-incidente publicada em**, que marca o momento atual.

### Decidir quem é avisado, e quando ele aparece

Desligue **Notificar assinantes** para publicar sem avisar os assinantes. Altere **Análise pós-incidente publicada em** para mostrar outro horário ao lado do post-mortem.

### Publicar

Clique em **Salvar alterações**. O cartão agora mostra **Análise pós-incidente visível na Página de status?**, **Notificar assinantes**, **Status de notificação do assinante** e **Análise pós-incidente publicada em**.
:::

O que decide se os clientes o veem, e se ficam sabendo:

- **O incidente precisa estar na página de status.** Uma página de status só mostra um post-mortem em um incidente que ela mostra: **Visível na página de status** ligado, e o incidente não privado.
- **A nota precisa dizer algo.** Um post-mortem publicado com a nota vazia não é exibido, e ninguém é avisado.
- **Os assinantes são avisados uma vez**, na primeira vez que a página de status mostra o post-mortem. Salvá-lo de novo, ou editá-lo enquanto está publicado, atualiza a página sem avisar ninguém. Tirá-lo e publicá-lo de novo os avisa de novo. Um publicado enquanto o incidente está oculto é enviado quando o incidente fica visível.
- **Notificar assinantes é lido quando a notificação sai.** Ligá-lo depois que o post-mortem foi publicado não envia nada.

**Status de notificação do assinante** mostra se a notificação saiu, e oferece **Tentar novamente** quando falhou. Veja [O post-mortem](/docs/status-pages/subscribers#o-post-mortem) para cada caso, e [Tentar novamente e reenviar](/docs/status-pages/subscribers#tentar-novamente-e-reenviar).

**Análise pós-incidente publicada em** é também o momento em que o post-mortem conta como publicado para a medição **Tempo até o post-mortem**: veja [Medições prontas](/docs/incidents/settings#medições-prontas).

## Acompanhar em que ponto está cada post-mortem

O post-mortem de cada incidente está em um dos status de post-mortem do projeto, mostrado em **Status** no topo do cartão **Post-mortem**. Um projeto novo tem quatro. Um post-mortem em **Não iniciado** ou **Rascunho** ainda está pendente; um em **Concluído** ou **Não necessário**, não:

| Status | O que significa | Ainda pendente |
| --- | --- | --- |
| **Não iniciado** | Ninguém escreveu este post-mortem ainda. | Sim |
| **Rascunho** | O post-mortem está sendo escrito. | Sim |
| **Concluído** | O post-mortem está escrito e concluído. | Não |
| **Não necessário** | Este incidente não precisa de um post-mortem. | Não |

### Como um post-mortem avança

O OneUptime move um post-mortem sozinho em três momentos:

- O post-mortem de um novo incidente começa em **Não iniciado**, ou em **Rascunho** quando o incidente é declarado com uma nota, ou em **Concluído** quando essa nota é publicada junto.
- A primeira nota de um post-mortem em **Não iniciado** o move para **Rascunho**, seja alguém escrevendo, aplicando um modelo ou o OneUptime AI redigindo.
- Publicá-lo na página de status o move para **Concluído**, a menos que ele já esteja concluído.

Ele nunca volta: esvaziar a nota, ou tirar o post-mortem da página de status, deixa o status onde está. Um status que alguém escolhe no mesmo salvamento sempre prevalece.

### Movê-lo você mesmo

Clique no status, na página **Post-mortem** do incidente ou na linha dele na lista de post-mortems, e escolha um em **Mover o post-mortem para**. O post-mortem é movido na hora. Mover um post-mortem exige os papéis que o escrevem, e quem pode ler o incidente vê em que ponto está o post-mortem dele.

### Adaptar os status ao seu processo

Se o seu processo tem uma etapa própria, como uma revisão, adicione um status para ela. Abra **Incidentes → Configurações → Modelos e notas → Status de post-mortem**, clique em **Criar: Status do post-mortem** e dê a ele um nome, como **Em revisão**, uma cor e uma descrição. Um status novo entra logo acima de **Concluído**; arraste um status para mudar sua posição. No OneUptime Cloud, adicionar ou alterar um status requer o plano **Growth** ou superior.

A posição de um status define como ele conta, mostrado em **Conta como**: acima de **Rascunho**, **Não iniciado**; de **Rascunho** para baixo, **Em andamento**; de **Concluído** para baixo, **Concluído**, e não está mais pendente. **Em revisão**, entre os dois, ainda está pendente; **Não necessário**, abaixo de **Concluído**, não.

**Não iniciado**, **Rascunho** e **Concluído** são integrados, porque o OneUptime move os post-mortems para eles: você pode renomeá-los e mudar sua cor, mas não excluí-los nem arquivá-los, e eles mantêm sua ordem. Arquive um status que você não usa mais pelo menu **⋯** da linha dele: ninguém pode mover um post-mortem para ele de novo, os post-mortems que estão nele ficam até alguém movê-los, e a lista ainda filtra por ele. **Status de post-mortem arquivados**, recolhido abaixo da tabela, lista esses status, com **Desarquivar** para trazer um de volta. Criar, editar e excluir status exige o papel Proprietário do projeto, Administrador do projeto ou Administrador de incidentes, ou um papel personalizado com a permissão correspondente sobre status de post-mortem.

## Ver todos os post-mortems

**Incidentes → Post-mortems** lista o post-mortem de cada incidente do projeto, do mais recente para o mais antigo, com as colunas **Incidente**, **Título**, **Status do post-mortem**, **Gravidade**, **Proprietários** e **Declarado**. **Ver** em uma linha abre a página **Post-mortem** do incidente.

Acima da lista, um bloco por status conta os post-mortems que estão nele. Clique em um bloco para listar só esses, e clique de novo para listar todos.

Filtre a lista com os chips acima dela: **Proprietário**, uma pessoa ou uma equipe; **Gravidade**; **Status do post-mortem**; **Estado do incidente**; **Rótulos**; e **Recursos afetados**. Para ver quais post-mortems uma equipe ainda deve dos seus incidentes mais graves, escolha a equipe em **Proprietário**, a gravidade em **Gravidade**, e **Não iniciado** e **Rascunho** em **Status do post-mortem**. Os filtros ficam no endereço da página, então você pode salvar a lista nos favoritos ou compartilhá-la.

Para alterar vários de uma vez, selecione-os e abra **Ações em massa**: **Alterar status do post-mortem** move todos para um mesmo status, como **Não necessário** para incidentes que não precisam de um, e **Adicionar proprietário** e **Remover proprietário** mudam quem são os proprietários.

## Acompanhar as ações do post-mortem

As ações de acompanhamento de um post-mortem são o que a sua equipe vai fazer para que o incidente não se repita. Cada uma é um registro no incidente, com proprietário, prioridade, prazo e status, para que nenhuma fique só como uma linha na nota que ninguém acompanha. O cartão **Ações de acompanhamento** fica abaixo do cartão **Post-mortem**, na página **Post-mortem** do incidente.

- Para adicionar uma, digite-a na linha abaixo da lista e clique em **Adicionar ação**.
- Para dar um proprietário a uma ação, escolha **Atribuir a mim** ou **Atribuir a outra pessoa** no menu **⋯** dela.
- Para dar um prazo a uma ação, escolha **Editar ação** no menu **⋯** dela e defina o **Prazo**. Uma ação em aberto com o prazo vencido aparece como atrasada, em vermelho.
- Para indicar quais importam mais, defina a **Prioridade** delas na mesma janela: **Alto**, **Médio** ou **Baixo**. Ela é opcional.
- Para indicar onde o trabalho é acompanhado, como um ticket no Jira ou no ServiceNow, coloque o endereço dele em **Link**, na mesma janela. A ação passa a mostrá-lo como um link, que abre em uma nova aba. [Um workflow pode preenchê-lo](#manter-o-jira-ou-o-servicenow-em-dia).
- Para encerrar uma ação, marque a caixa dela quando ela estiver concluída. **Marcar como “Não será feita”**, no menu **⋯** dela, encerra a ação quando a equipe decide não fazê-la, e **Reabrir** a abre de novo. Cada ação encerrada mostra quem a encerrou e quando.

O cartão mostra quantas estão concluídas, sem contar as marcadas como **Não será feita**. Adicionar, encerrar e passar uma ação para outra pessoa fica registrado no feed do incidente.

### Registrar as ações que a sua nota lista

O rascunho do OneUptime AI e todos os modelos de post-mortem terminam com uma seção de ações de acompanhamento: uma checklist, ou uma tabela com as colunas `Owner`, `Priority` e `Due Date`. Quando a nota tem uma seção assim, o cartão aponta os itens que ainda não foram registrados no incidente, com um botão que registra todos eles. Cada um vira uma ação:

- uma caixa marcada é registrada como concluída;
- um prazo que a nota escreve como data, como 2026-11-20, vira o prazo da ação, no seu fuso horário;
- uma prioridade `High`, `Medium` ou `Low` vira a prioridade da ação, e o primeiro link que ela contém vira o link da ação;
- um item que já está registrado, com o mesmo título, fica de fora, então registrar de novo não acrescenta nada.

O título da seção pode ser `Action Items`, `Follow-ups`, `Next Steps` ou `How We Prevent It`, ou essas mesmas palavras em outro dos idiomas do Dashboard.

### Transformar uma ação em um pull request, um teste ou um monitor

Cada ação em aberto pode virar aquilo que ela pede, pelo menu **⋯** dela:

| Opção | O que acontece |
| --- | --- |
| **Abrir um pull request com IA** | O OneUptime AI faz a alteração em um repositório que você escolhe e abre um pull request para revisão. O incidente e o post-mortem dele vão junto com o pedido. |
| **Escrever um teste com IA** | O OneUptime AI escreve um teste que teria detectado o incidente, no próprio framework de testes do repositório, e abre um pull request com ele. |
| **Criar monitor** | **Criar monitor** abre já com o nome da ação. Depois que o monitor é criado, a ação passa a citá-lo e fica concluída. |

A ação então mostra no que se transformou: a etapa da tarefa dela, como **Tarefa em andamento** ou **Pull request aberto**, com um link para a tarefa em [Código](/docs/ai/ai-agent), e o pull request dela; ou o monitor. Quando o pull request é mesclado, a ação fica concluída sozinha, e o feed do incidente registra isso.

As duas opções com IA exigem a IA ligada para o projeto e um repositório em que o OneUptime AI possa trabalhar. Sem nenhum conectado, o menu oferece **Conectar um repositório** no lugar delas. Fazer o pedido exige o mesmo que pedir em Código, além da permissão para editar a ação.

Em um incidente privado, a tarefa e o pull request dela só são lidos por quem pode ler o incidente. O pedido nomeia o incidente só pelo número e pede ao OneUptime AI que o deixe fora do pull request, que todos com acesso ao repositório leem.

### Ver todas as ações

**Incidentes → Ações de acompanhamento** lista as ações de todos os post-mortems do projeto, com os prazos mais próximos primeiro, mostrando o incidente, o proprietário, a prioridade, o prazo, o status e o link de cada uma. Clique na coluna **Prioridade** para colocar as mais importantes no topo. Filtre por **Status**, **Proprietário**, **Prioridade** e **Prazo**, e **Ver** em uma linha abre a página **Post-mortem** do incidente.

Ler as ações exige o mesmo que ler o incidente. Adicioná-las, alterá-las e excluí-las exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão correspondente sobre ações de post-mortem. Assim como o incidente, as ações de um incidente privado só são visíveis para seus usuários proprietários, os membros das suas equipes proprietárias, os Administradores do projeto e os Proprietários do projeto.

### Manter o Jira ou o ServiceNow em dia

Se a sua equipe acompanha o trabalho em outra ferramenta, um [workflow](/docs/workflows/index) abre lá um ticket para cada ação e coloca o endereço do ticket no **Link** dela. O OneUptime não tem sincronização própria: nada sai dele a menos que um workflow que você ativar o envie.

Para o Jira, comece com dois modelos, em **Jira** na janela **Criar um fluxo de trabalho**:

- **Create a Jira issue when a postmortem action item is added** abre um item para cada ação nova.
- **Close the postmortem action item when its Jira issue is done** fecha a ação no OneUptime quando o trabalho é concluído no Jira.

[Modelos para ações de acompanhamento](/docs/integrations/jira#modelos-para-ações-de-acompanhamento) diz do que cada um precisa.

Para o ServiceNow, ou qualquer outra ferramenta com uma API, monte o workflow com três blocos:

1. O gatilho **Ao criar: Ação de post-mortem**. Em **Campos a repassar**, clique em **Adicionar campo** e escolha o que o ticket precisa, como **Descrição** e **Prioridade**.
2. Um bloco **Chamada de API POST (JSON)** que cria o ticket, como [ServiceNow](/docs/integrations/servicenow#criar-o-registro) mostra para um incidente. Defina o **Identifier** dele como `create-ticket`.
3. Um bloco **Atualizar: Ação de post-mortem (um registro)** que grava de volta o endereço do ticket. Defina a **Consulta** dele como `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, e os **Dados (objeto JSON)** como:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

Para fechar a ação a partir da outra ferramenta, faça-a chamar um segundo workflow com um gatilho **Webhook**, que encontra a ação pelo `link` dela, como faz o segundo modelo do Jira.

Nenhum workflow começa com as ações de acompanhamento de um incidente privado, então elas ficam no OneUptime.

## Post-mortems de episódios

Um episódio de incidentes também tem uma página **Post-mortem**, em **Investigação**: um único relatório para todos os incidentes do episódio. Clique em **Editar post-mortem** para escrevê-lo, e em **Salvar alterações** para salvá-lo: o post-mortem de um episódio é escrito em um diálogo, não em conjunto, e não tem comentários nem histórico de versões. **Aplicar modelo** e **Generate with AI**, no cartão dele, abrem esse diálogo com o post-mortem preenchido, para você ler e alterar antes de salvar, e a IA lê o episódio e os incidentes membros dele.

O post-mortem de um episódio é só a nota: não tem anexos, e nenhuma página de status o exibe. O OneUptime AI não redige um sozinho quando um episódio é resolvido. Gerá-lo exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão Edit Incident Episode. Ele também não tem status, e a lista de post-mortems não o inclui.

Alertas e eventos de manutenção não têm post-mortem.

## Pela API

Um post-mortem é um conjunto de campos do incidente, lidos e escritos por `/api/incident` como o resto do incidente:

| Campo | O que é |
| --- | --- |
| `postmortemNote` | O que o post-mortem diz, em Markdown, como a sua equipe o escreveu por último. |
| `showPostmortemOnStatusPage` | Se o post-mortem está publicado nas suas páginas de status. Começa como `false`. |
| `notifySubscribersOnPostmortemPublished` | Se os assinantes são avisados quando ele é publicado. Começa como `true`. |
| `postmortemPostedAt` | O horário que a página de status mostra ao lado dele. |
| `postmortemStatusId` | O status do post-mortem: um dos status do projeto, em `/api/incident-postmortem-status`. |

Uma `postmortemNote` escrita pela API é mesclada ao post-mortem que a sua equipe está escrevendo: todos os editores abertos a mostram na hora, e as edições que ainda não estão na nota são mantidas. O feed do incidente a registra na hora.

Escrever `showPostmortemOnStatusPage` como `true` sobre uma `postmortemNote` já escrita publica o post-mortem, como faz **Editar publicação**. Isso também move o post-mortem para **Concluído**, a menos que a mesma escrita defina `postmortemStatusId`.

Os comentários de um post-mortem são registros próprios, em `/api/incident-postmortem-comment`: cada um com o seu `incidentId`, a sua `note`, o `threadId` do comentário a que responde, o `quotedText` sobre o qual foi deixado, os `mentionedUserIds` que avisa e, no comentário que inicia uma discussão, `isResolved`. As versões dele ficam em `/api/incident-postmortem-version`: cada uma com `incidentId`, `markdown`, `name` e `kind` (`Saved`, `EditingSession` ou `BeforeReplace`). Uma versão que você cria guarda o post-mortem como ele está naquele momento, seja qual for o `markdown` que você enviar.

As ações de acompanhamento de um post-mortem são registros próprios, em `/api/incident-postmortem-action-item`: cada uma com `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` ou `Low`), `dueDate`, `link` (um endereço `http` ou `https`) e `status` (`Open`, `Done` ou `WontDo`). Os workflows podem começar quando uma delas é criada, alterada ou excluída. Um workflow também pode preencher esses campos.

## Solução de problemas

:::details O post-mortem mostra Offline ou Não salva
**Offline** significa que a página perdeu a conexão com o OneUptime. Continue escrevendo: as suas edições ficam na página e são enviadas assim que a conexão voltar, e então a página mostra **Salvo** de novo. **Não salva** significa que o OneUptime não guardou as suas últimas edições: você não pode mais alterar o post-mortem, ou ele está grande demais para ser guardado, e a dica dele diz qual dos dois. Antes de sair da página, copie o que você escreveu com **Copiar como Markdown**. Um post-mortem grande demais para ser guardado volta a ser salvo assim que você remove parte dele.
:::

:::details Aplicar modelo não aparece no cartão
O projeto ainda não tem um modelo de post-mortem, ou o seu papel não pode lê-los. Crie um em **Incidentes → Configurações → Modelos e notas → Modelos de post-mortem**. No OneUptime Cloud, os modelos exigem o plano Growth.
:::

:::details Generate with AI diz que a IA está desligada, ou que falta permissão
Ligue a IA em **Configurações do projeto → IA → Recursos de IA**. Gerar exige o papel Proprietário do projeto, Administrador do projeto, Membro do projeto, Administrador de incidentes ou Membro de incidentes, ou um papel personalizado com a permissão Edit Incident.
:::

:::details O post-mortem não está na página de status
Verifique três coisas: **Publicar na Página de status** está ligado, a nota não está vazia, e o incidente aparece na página de status (**Visível na página de status** ligado, e não privado).
:::

:::details Os assinantes não foram avisados do post-mortem
**Notificar assinantes** estava desligado na publicação, ou o incidente está oculto: nesse caso ele é enviado assim que o incidente fica visível. **Status de notificação do assinante** no cartão diz qual foi.
:::

:::details Nenhum rascunho da IA apareceu quando o incidente foi resolvido
O incidente já tinha uma nota, o post-mortem já estava publicado, nenhuma regra de post-mortem correspondeu a ele, ou **Redigir um post-mortem quando um incidente é resolvido** está desligado. A IA precisa estar ligada para o projeto, e o projeto não pode ter atingido os seus limites diários de IA. Quando a transcrição da chamada do incidente está a caminho, o rascunho chega assim que o OneUptime AI a lê.
:::

:::details O status de um post-mortem não mudou quando a nota foi escrita
Só um post-mortem em **Não iniciado**, ou em um status seu acima de **Rascunho**, avança sozinho, com a primeira nota. Um que já está em andamento ou concluído fica onde está, assim como um status que alguém escolheu no mesmo salvamento. Mova-o você mesmo pelo status: veja [Movê-lo você mesmo](#movê-lo-você-mesmo).
:::

## Próximos passos

:::cards
- [Visão geral dos incidentes](/docs/incidents/index): As outras páginas do incidente, da declaração à resolução.
- [Configurações e automação de incidentes](/docs/incidents/settings): Os modelos de post-mortem e a medição do tempo até o post-mortem.
- [Assinantes e comunicados](/docs/status-pages/subscribers): Tudo o que uma página de status diz aos seus assinantes.
- [AI SRE](/docs/ai/ai-sre): O que o OneUptime AI faz sozinho depois de um incidente.
:::
