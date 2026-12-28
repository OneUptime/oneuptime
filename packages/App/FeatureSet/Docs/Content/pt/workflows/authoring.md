# Criar um workflow

Você monta um workflow no **Construtor** dele: um canvas onde você adiciona blocos, liga um ao outro e preenche as configurações de cada um. Esta página mostra como criar um workflow, [adicionar blocos](#adicionar-blocos), [ligá-los](#ligar-blocos) e [configurá-los](#configurar-um-bloco), [passar valores entre eles](#usar-valores-de-blocos-anteriores) e [ligar o workflow](#ligar-o-workflow).

Para criar um workflow, abra **Fluxos de trabalho** e clique em **Criar fluxo de trabalho**. A caixa de diálogo **Criar um fluxo de trabalho** pergunta primeiro como você quer começar e depois um nome. Um modelo que precisa de configurações próprias, como uma URL de webhook do Slack, pede essas configurações em mais um passo e as salva como variáveis do workflow, para que você possa alterá-las depois sem editar o workflow. Um modelo que aciona pessoas pergunta nesse passo quem acionar, escolhendo entre os usuários, equipes, escalas de plantão ou políticas de plantão do seu projeto.

Escolha como começar:

- **Começar do zero**, no topo da caixa de diálogo, dá a você um canvas vazio. A maioria dos workflows começa por aqui.
- **Ou começar a partir de um modelo** lista alguns modelos **Recomendados**. Para os outros, escolha uma categoria ao lado da caixa de busca, como **Incidentes**, **Monitores** ou **Jira**, ou **Todos os modelos**, ou digite em **Pesquisar modelos…**. Todas as palavras que você digita precisam corresponder.

Clique em um modelo para ver o que ele faz: o gatilho, os blocos que o compõem e as configurações que ele vai pedir. Depois clique em **Usar este modelo**, ou dê um clique duplo no modelo. Na caixa de busca, as setas escolhem um modelo e **Enter** o usa. `/` leva você de volta à caixa de busca.

Os workflows são criados desligados, então o gatilho deles não os inicia até você ligá-los. Um novo workflow abre no **Construtor**, o canvas onde você o projeta.

Você também pode descrever um workflow ao Ask AI e deixar que ele o crie para você. Ele encontra o gatilho e as etapas, configura-os e conecta-os, e pede sua aprovação antes de salvar o workflow. Um novo workflow começa desativado: leia-o no Builder, preencha senhas, tokens ou URLs de webhook que ele deixou para você, pois o Ask AI nunca os pede na conversa, e então ative-o você mesmo. O Ask AI pode alterar um workflow da mesma forma. Na página de um workflow, "este workflow" significa aquele. Ele salva em seu nome, então só pode fazer o que você pode fazer no Builder, e o Builder mostra as alterações assim que são salvas. Se o workflow for salvo enquanto uma alteração do Ask AI aguarda sua aprovação, por você no Builder ou por outra pessoa, aprová-la mantém o que foi salvo. Quando as duas alterações são em etapas diferentes, o Ask AI faz a alteração dele sobre o que foi salvo e avisa. Quando elas mexem na mesma etapa, nada é alterado: o Ask AI diz que o workflow mudou e propõe a alteração de novo sobre o workflow como ele está agora. O Ask AI escreve uma alteração a partir do workflow como o leu pela última vez. Se o workflow foi salvo depois disso, e a alteração desfaria parte do que foi salvo, o cartão diz isso antes que você aprove e cita as etapas, por exemplo "Esta alteração desfaz o que foi salvo depois que a IA leu o workflow: Send Message to Slack." Para manter o que foi salvo, pule a alteração e peça ao Ask AI que leia o workflow de novo. Mover cartões nunca conta, nem uma configuração alterada em uma etapa que a alteração do Ask AI deixa como está. Se o Ask AI nunca leu as etapas do workflow, o cartão também diz isso. Em Execução automática, em que ninguém aprova as ações, o Ask AI não faz uma alteração assim: ele lê o workflow de novo e faz a alteração sobre o workflow como ele está agora.

## O canvas

Um workflow criado do zero abre com um único bloco tracejado escrito **Escolha o que inicia este fluxo de trabalho**. Esse bloco é o ponto de partida: clique nele para escolher um gatilho. Um workflow criado a partir de um modelo abre com os blocos já no lugar.

Todo workflow tem exatamente um **gatilho** no topo. Todo o resto é um **componente** que faz alguma coisa. Para trocar o gatilho, exclua-o: o espaço reservado tracejado volta ao lugar dele, e clicar nele permite escolher outro. Excluir um bloco também exclui as linhas dele, então ligue de novo o novo gatilho ao primeiro bloco.

As alterações são salvas automaticamente, um instante depois de você fazê-las. Um selo na barra de ferramentas acompanha isso: **Salvando…** enquanto a alteração está a caminho, depois **Salvo**. Se uma alteração não puder ser salva, o selo mostra **Não foi possível salvar**, com o motivo quando você passa o mouse por cima, e **Tentar novamente** ao lado. Enquanto isso, as suas alterações continuam no canvas, e a próxima alteração que você fizer tenta de novo. Se você sair da página antes de uma alteração ser salva, precisa confirmar antes. O canvas não tem botão de salvar nem uma etapa de publicação separada. Um erro também é salvo, por isso o Construtor guarda cada alteração para que você possa desfazê-la: veja [Desfazer, refazer e histórico de versões](#desfazer-refazer-e-histórico-de-versões).

Duas pessoas podem ter o mesmo fluxo de trabalho aberto. Se outra pessoa o salvar depois que você o abriu, em outro Construtor ou pela API, o Construtor não salva a sua alteração por cima da dela: o selo mostra **Não salva**, e uma caixa de diálogo lista o que foi alterado. **Mostrar as alterações deles** coloca a versão deles no canvas, e **Desfazer** traz a sua de volta. **Manter a minha** salva a sua versão, e a deles continua no histórico de versões. Nada se perde, seja qual for a sua escolha.

## Adicionar blocos

| Para adicionar         | Clique em                                                      | Painel que se abre            |
| ---------------------- | -------------------------------------------------------------- | ----------------------------- |
| O gatilho              | O bloco tracejado de espaço reservado, ou **Adicionar gatilho** na barra de ferramentas | **Adicionar gatilho**         |
| Qualquer outro bloco   | **Adicionar componente**, na barra de ferramentas acima do canvas | **Adicionar componente**   |

O botão da barra de ferramentas mostra **Adicionar gatilho** enquanto o workflow não tem um gatilho, e **Adicionar componente** assim que tem um.

Os dois painéis abrem nos blocos que a maioria dos workflows usa, em **Populares**, seguidos pelos outros blocos integrados. Em **Recursos do OneUptime**, clique em um recurso como **Incidente** para ver o que dá para fazer com ele; **Navegar por todos os recursos** lista todos. Ou pesquise: digite algumas palavras, como `create incident`, e o resultado mais próximo aparece primeiro. Pressione `/` para ir à caixa de busca, as setas para percorrer os resultados e **Enter** para adicionar o bloco destacado. Clicar em um bloco o adiciona.

Um novo bloco aparece abaixo do bloco mais baixo do canvas, e um novo gatilho ocupa o lugar do bloco tracejado, no topo. O novo bloco fica selecionado e, se cair fora da área visível, o canvas rola só o suficiente para mostrá-lo. As configurações dele não se abrem sozinhas: clique no bloco quando estiver pronto para configurá-lo. Enquanto as configurações obrigatórias não estiverem preenchidas, ele mostra **Click to set up**.

Arraste os blocos para onde quiser; o canvas os encaixa em uma grade enquanto você arrasta. As posições dos blocos são salvas, então a próxima pessoa vê a mesma disposição que você deixou.

## O que há em um bloco

| Campo                                 | O que faz                                                                                                                                                                                                                                                                                                      |
| ------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Identifier** (em **ID**)            | O ID curto mostrado no bloco, como `log-1`. É assim que outros blocos se referem a este, então renomeá-lo quebra todas as referências `{{local.components.…}}` que apontam para ele. O título do bloco é o nome do próprio componente e não pode ser alterado.                                                    |
| **Configurações**                     | O que o bloco precisa para fazer o trabalho dele: uma URL, um canal do Slack, o corpo de uma mensagem. Campos opcionais têm a marca **(Opcional)**; todo o resto é obrigatório. Uma chave de liga/desliga não tem nenhuma das duas, porque sempre tem um valor. As configurações menos usadas ficam recolhidas em **Mais campos**, cujo cabeçalho as nomeia e mostra as que estão preenchidas. |
| **Input**                             | O ponto na borda de cima, onde chegam as linhas dos blocos anteriores. Gatilhos não têm: nada roda antes deles.                                                                                                                                                                                                 |
| **Saídas**                           | Os pontos ao longo da borda de baixo, com rótulos logo acima, de onde saem as linhas para os próximos blocos. Muitos blocos têm saídas **Sucesso** e **Erro** separadas, para você tratar os dois casos.                                                                                                       |

## Ligar blocos

Arraste de um ponto na parte de baixo de um bloco até o ponto no topo do próximo. A linha que você desenha decide o que roda em seguida.

- Se você liga a partir de **Sucesso**, o próximo bloco só roda quando o anterior funcionou.
- Se você liga a partir de **Erro**, o próximo bloco só roda quando o anterior falhou.
- Se você não liga uma saída, esse caminho simplesmente para.

```mermaid title="Só a saída que um bloco toma leva a algum lugar"
flowchart TB
    hook["Webhook"] -->|"Saída"| check{"Se / Senão"}
    check -->|"Sim"| post["Chamada de API POST (JSON)"]
    check -->|"Não"| ends(["Nada ligado, então<br/>a execução termina"])
    post -->|"Sucesso"| slack["Enviar mensagem ao Slack"]
    post -->|"Erro"| log["Registro"]
```

Você pode ligar uma saída a vários blocos. Todos rodam, mas um depois do outro, em uma única fila, não em paralelo. Não conte com a ordem entre os ramos nem com que eles se sobreponham no tempo.

Cada bloco roda no máximo uma vez por execução. Uma linha que leva a um bloco que já rodou — subindo no canvas, ou a partir de um segundo ramo depois que o primeiro chegou a ele — para a execução com um erro, então um workflow não consegue entrar em loop.

## Configurar um bloco

Clique em um bloco para abrir as configurações dele em uma caixa de diálogo, ou chegue até ele com **Tab** e pressione **Enter**. Preencha as configurações e clique em **Salvar**.

Cada configuração tem o campo de que o valor dela precisa:

| A configuração contém                            | Você recebe                                                                    |
| ------------------------------------------------ | ------------------------------------------------------------------------------ |
| Palavras: uma mensagem, um prompt, um valor a registrar | Uma caixa que cresce enquanto você digita. **Enter** começa uma nova linha. |
| Um valor curto: uma URL, um ID, um assunto       | Uma única linha.                                                               |
| Código ou HTML                                   | Um editor de código.                                                           |
| JSON                                             | Um editor de JSON.                                                             |
| Ligado ou desligado                              | Uma chave com o nome dela ao lado. Clique na chave ou no nome para alterná-la. |

A caixa de diálogo abre no que você provavelmente veio procurar. Para um gatilho **Webhook**, é a URL dele, com um botão **Copiar URL**, os métodos que ele aceita e uma requisição de exemplo. Para um gatilho **Manual**, é como o workflow é iniciado. Qualquer outro bloco abre nas configurações dele. Um bloco sem configurações não tem seção **Configurações**.

Abaixo disso, de cima para baixo:

- **ID**, **Entradas** e **Saídas**, lado a lado — o identificador do bloco, de onde ele é alcançado e o que roda depois dele.
- **Returns** — os dados que este bloco entrega aos passos seguintes. Cada valor mostra a referência exata que o lê, com um botão para copiá-la.
- **How to use** — o que o bloco faz em uma frase, os passos para configurá-lo, um exemplo para copiar e os erros mais comuns. O exemplo é montado a partir do seu workflow: usa o ID deste bloco, e os valores do gatilho onde coloca dados em uma mensagem. **Saiba mais** abre a explicação mais longa, e os links levam ao guia completo. Todo bloco tem uma, e o botão **How to use** no topo da caixa de diálogo vai direto para ela.

O rodapé tem:

- **Excluir** — remove este bloco. Ele pergunta antes e nomeia o bloco pelo tipo e pelo identificador, como **Send Email (send-email-2)**, para você saber qual de vários blocos iguais vai embora.
- **Run just this step** — roda só este bloco, sem o resto do workflow. Os valores que ele teria lido de outros passos chegam vazios, e tudo o que ele envia, grava ou exclui acontece de verdade. Ele pula todas as condições antes do bloco, então só quem pode editar o workflow pode usá-lo.

### Usar valores de blocos anteriores

A maioria das configurações pode usar um valor de um bloco anterior ou uma variável — é assim que os dados passam de um bloco para o próximo. Cada uma dessas configurações tem um botão **{ }** no fim. Ele abre uma lista dos valores que você pode usar: cada bloco anterior pelo nome, com cada valor que ele devolve — como se chama, o que contém e o tipo —, e depois as variáveis do seu workflow e as globais. Pesquise na lista, escolha um com o mouse ou com as setas e **Enter**, e o valor vai para onde está o cursor.

Na configuração, um valor aparece como um chip, como **Webhook › Request Body**. Passe o mouse por cima para ver a referência que ele representa, `{{local.components.webhook-1.returnValues.request-body}}`, que é o que fica salvo. O cursor pula um chip de uma vez, **Backspace** o remove inteiro e copiá-lo copia a referência. Se você conhece a sintaxe, digite `{{`: a mesma lista se abre abaixo da configuração e vai se estreitando enquanto você digita.

- **Os valores que existem vêm primeiro, e o resto aparece à parte.** São oferecidos o gatilho e os blocos que rodam antes deste. Um bloco que roda antes deste só em algumas execuções — depois de uma saída de um **Se / Senão**, por exemplo — avisa, porque os valores dele podem estar vazios aqui. Um bloco que roda depois, ou em um ramo que não leva até aqui, aparece no fim, recolhido e esmaecido, com o motivo, e os valores dele não podem ser escolhidos. Enquanto um bloco não estiver ligado, só os valores do gatilho aparecem, e a lista avisa.
- **Um registro se abre nos campos dele.** Um bloco Find One ou On Create devolve um registro inteiro. Escolha-o para ver os campos: primeiro os que o bloco repassa, indicados no **Campos a repassar** dele, e depois, à parte, os que ele não repassa, que aqui ficam vazios. Um valor JSON ou um conjunto de cabeçalhos se abre em uma caixa onde você digita um caminho, como `title` ou `alerts[0].status`.
- **Depois que um bloco roda, a lista sabe o que há nos valores dele.** Cada valor diz o que continha na última execução — `"production"` ou `3 fields` —, e um valor JSON ou um conjunto de cabeçalhos se abre nos campos que tinha, cada um com o seu conteúdo. Assim, do **Corpo da Requisição** de um Webhook você escolhe **incident.title** em vez de digitar um caminho. A busca também encontra esses campos: digite `title`, ou `{{` e o começo de um caminho. Os campos de um registro também mostram o que continham. Os campos vêm da última execução, então um que uma requisição posterior omitir fica vazio nessa execução. Um valor que parece um segredo, como um cabeçalho `Authorization`, um token ou uma senha, aparece sem o conteúdo.
- **Um Webhook que ainda não recebeu nenhuma requisição avisa** no topo dos valores dele, com **Copiar requisição de teste**: um comando `curl` que envia `{"message": "Hello"}` para a URL de webhook do workflow. Rode-o em um terminal com a lista aberta, e os campos da requisição aparecem nela assim que a execução que ela inicia terminar, normalmente em segundos. Só quem pode ver a URL do webhook tem o botão. Enquanto o workflow está desligado, a URL dele recusa requisições, então a lista oferece **Testar com "Executar fluxo de trabalho"** no lugar: os campos da requisição que você enviar por ali aparecem do mesmo jeito. Um gatilho E-mail recebido que ainda não recebeu nenhum e-mail avisa no mesmo lugar; envie um e-mail para o endereço dele, e os cabeçalhos e anexos aparecem do mesmo jeito.
- **Os editores de código têm Insert value na barra de ferramentas.** Em JSON, ele acrescenta as aspas de que um valor precisa dentro de um documento. **Executar JavaScript personalizado** lê valores pelos **Argumentos** dele, então o código não tem seletor.
- **Números, senhas, chaves e datas mantêm o próprio controle,** com **{ }** ao lado. Um valor escolhido substitui o controle, e **abc** volta para a digitação.

Um chip fica âmbar quando o que ele lê não está lá: um bloco que foi renomeado ou excluído, um valor que o bloco não devolve, um bloco que roda depois, um campo de um registro que o bloco dele não repassa ou uma variável que não existe. A dica dele diz qual é o caso. Veja [Variáveis](/docs/workflows/variables) para a sintaxe das referências.

## Verificações enquanto você monta

O Construtor verifica o grafo inteiro a cada alteração e informa o que encontra em um selo na barra de ferramentas. Clique no selo para abrir **Problems with this workflow**, que lista cada problema e leva você ao bloco responsável. No canvas, um bloco cujas configurações obrigatórias ainda estão vazias mostra **Click to set up**, e um bloco com qualquer outro problema leva um selo no canto: vermelho para um erro, âmbar para um aviso. Passe o mouse no selo para ler o que está errado.

Ele pega os erros que, de outro jeito, ficam invisíveis até uma execução dar errado:

- um workflow sem gatilho;
- dois blocos com o mesmo ID, ou um ID com um ponto;
- um bloco ao qual nada está ligado;
- uma configuração obrigatória deixada vazia;
- JSON malformado;
- espaços dentro de `{{ }}`;
- referências a um passo ou a um valor de retorno que não existe.

Uma coisa ele não consegue verificar: se o nome de uma variável existe. As configurações de um bloco conseguem — uma referência a uma variável que não existe aparece ali como um chip âmbar. Em qualquer outro lugar, uma variável renomeada só aparece no log da execução.

## O seu primeiro workflow

O jeito mais rápido de pegar o jeito do canvas é um workflow de dois blocos que você inicia manualmente:

:::steps
1. Clique no bloco tracejado de espaço reservado e depois em **Manual**, no painel **Adicionar gatilho**.
2. Clique em **Adicionar componente** e depois em **Registro**, em **Populares**. O novo bloco aparece abaixo do gatilho. Ligue o ponto **Executar** do gatilho ao ponto de entrada do bloco Log, mais abaixo.
3. Clique no bloco Log, que mostra **Click to set up**, e digite `Hello from ` no **Valor** dele. Clique em **{ }** e depois em **JSON**, em **Manual**. A configuração mostra **Manual › JSON** e salva `{{local.components.manual-1.returnValues.value}}`. `manual-1` é o **Identifier** do gatilho, mostrado no bloco do gatilho. Clique em **Salvar**.
4. De volta ao **Construtor**, clique em **Executar fluxo de trabalho**, coloque `{ "name": "Ada" }` no campo **JSON**, clique em **Executar fluxo de trabalho manualmente** e confirme com **Executar**. O workflow continua desligado, e não precisa estar ligado: uma execução que você mesmo inicia é uma **Execução de teste**.
5. Um painel **Execução do Fluxo de Trabalho** se abre sozinho e acompanha a execução. Ele mostra **Execução de teste** no topo, e o log mostra `Value:` seguido de `Hello from` e do JSON que você digitou.
:::

Esse ciclo — adicionar, ligar, configurar, executar, ler o log — é como você vai montar todo workflow.

> [!TIP]
> O JSON digitado em **Executar fluxo de trabalho** chega ao gatilho Manual como JSON. Para ler um campo dele, como `name`, acrescente o nome do campo à referência: `{{local.components.manual-1.returnValues.value.name}}`. Depois que o workflow rodar, o seletor de valores também lista os campos: abra **JSON**, em **Manual**.

## Ligar o workflow

Os novos workflows começam desabilitados, assim como qualquer workflow que você duplique ou importe. Desligado, o gatilho do workflow fica pausado, então nada o inicia sozinho, mas você ainda pode testá-lo. Enquanto um workflow está desligado, o Construtor avisa acima do canvas, com um botão **Ativar fluxo de trabalho**.

A chave **Habilitado** fica no topo do **Construtor**, ao lado de **Adicionar componente** e **Executar fluxo de trabalho**. Ela também está na página **Visão geral** do workflow, cujo cartão **Detalhes do Fluxo de Trabalho** mostra o estado atual com um selo verde **Habilitado** ou cinza **Desabilitado**: clique em **Editar fluxo de trabalho** e abra **Mais campos**. Só quem pode editar o workflow pode ligá-lo ou desligá-lo; os demais veem a chave em cinza.

Enquanto um workflow está desligado, o que o inicia decide se ele roda:

| Iniciado por                                               | Enquanto o workflow está desligado                                                                                                                                                         |
| ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| O gatilho dele: um agendamento, um evento do OneUptime ou um e-mail | Ignorado.                                                                                                                                                                          |
| **Executar fluxo de trabalho** ou **Run just this step**    | Roda, como **Execução de teste**. Os blocos dele rodam de verdade: uma mensagem é realmente enviada e um registro é realmente alterado. A execução fica marcada como **Execução de teste** nas listas de execuções e no topo da execução, com quem a iniciou. |
| Uma chamada à URL de webhook dele                          | Recusada com HTTP 400 e "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again."                                         |
| O bloco **Executar outro fluxo de trabalho** de outro workflow              | Esse bloco toma o caminho **Erro**, e o erro nomeia o workflow que ele chamou. Isso vale também em uma execução de teste: um workflow que ele chama precisa estar ligado. |

Então a ordem é: monte, teste com **Executar fluxo de trabalho** enquanto ele ainda está desligado, leia o log da execução e ligue **Habilitado** quando quiser que o gatilho dispare. Para testar um único bloco sem rodar o resto, use **Run just this step** nas configurações desse bloco.

Para pausar um workflow sem excluí-lo, desligue **Habilitado**. O gatilho dele para de iniciar execuções. Uma execução que está em andamento termina, mas uma que o gatilho iniciou e que está parada em um bloco **Pausa** é cancelada ao acordar e registrada como erro. Uma execução de teste continua.

## Organizar o canvas

- Arraste os blocos para movê-los. A disposição é salva.
- Para excluir uma linha, arraste uma das pontas dela para fora do ponto e solte em uma área vazia do canvas.
- Para excluir um bloco, clique nele e use **Excluir** no rodapé da caixa de diálogo de configurações. Selecionar um bloco ou uma linha e pressionar Backspace também o remove.
- Não há como duplicar um único bloco. **Duplicar: Fluxo de trabalho** na página **Configurações** do workflow copia o workflow, com a descrição e os rótulos dele. As variáveis, **Executar como**, o segredo do webhook e os proprietários ficam no original. O nome da cópia vem preenchido, numerado a partir dos workflows do projeto ("Nightly Sync" é copiado como "Nightly Sync 2"), e a cópia se abre, desabilitada.
- Empilhe os blocos de cima para baixo para que eles sejam lidos na direção em que rodam — as entradas ficam na borda de cima e as saídas na de baixo, então o fluxo desce naturalmente.

## Desfazer, refazer e histórico de versões

Toda alteração que você faz no canvas pode ser desfeita, mesmo que já tenha sido salva na hora.

- **Desfazer** e **Refazer** ficam no início da barra de ferramentas. Passe o mouse sobre um deles para ver o que ele desfaria ou refaria, e em qual bloco. Cada alteração é um passo: adicionar, excluir ou mover um bloco, ligar dois blocos ou remover a ligação entre eles, e salvar as configurações de um bloco. Arrastar um bloco é um passo só, por mais longe que você o arraste.
- O teclado também funciona: ⌘Z no Mac, ou Ctrl+Z, desfaz, e ⇧⌘Z, Ctrl+Shift+Z ou Ctrl+Y refaz. Enquanto você digita em um campo ou em um editor de código, as mesmas teclas desfazem o que você digitou.
- O que você desfaz é salvo como qualquer outra alteração. Desfazer só volta até o momento em que você abriu o Construtor; o histórico de versões vai mais longe.

**Histórico de versões**, na barra de ferramentas, lista cada versão salva do workflow, da mais recente para a mais antiga: quem a salvou, quando e o que ela alterou, como `Added "Send Email" (send-email-1)`. As alterações que você salva com menos de 10 minutos de intervalo entre elas formam uma única versão, então uma versão é um trecho de trabalho, e não cada clique. As alterações feitas pela API também são versões, e cada alteração que o Ask AI faz é uma versão própria, que diz que o Ask AI a fez por você. Restaurar a versão anterior desfaz exatamente o que o Ask AI fez. Quando a alteração do Ask AI foi feita sobre uma alteração que você ainda não tinha visto, o Builder as mostra como duas etapas: Desfazer desfaz só a alteração do Ask AI, e a alteração salva antes dela é a etapa anterior.

Para voltar a uma versão anterior:

:::steps
1. Clique em **Histórico de versões** na barra de ferramentas.
2. Clique em **Pré-visualização** na versão. A pré-visualização lista o que a restauração mudaria e mostra a versão em um canvas próprio. Clique em um bloco desse canvas para ler as configurações dele.
3. Clique em **Restaurar esta versão**. A versão volta para o canvas e é salva na hora.
:::

A restauração é uma alteração como qualquer outra. Ela é salva como uma nova versão que indica qual versão foi restaurada, então você pode desfazê-la ou restaurar a versão que tinha antes. Qualquer pessoa que possa abrir o workflow pode ver o histórico dele; restaurar uma versão exige permissão para editar o workflow. As 100 versões mais recentes de cada workflow são mantidas.

## Próximos passos

:::cards
- [Gatilhos](/docs/workflows/triggers): As cinco formas de um workflow começar.
- [Componentes](/docs/workflows/components): Todos os blocos que você pode adicionar, com as configurações e as saídas deles.
- [Variáveis](/docs/workflows/variables): Mova dados entre os blocos e mantenha os segredos fora deles.
- [Execuções](/docs/workflows/runs-and-logs): Confira o que cada execução fez, passo a passo.
:::
