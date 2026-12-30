# Linha do tempo de plantões

A linha do tempo de plantões mostra todas as escalas de plantão do seu projeto em uma única grade semanal ou mensal: uma linha por escala, uma coluna por dia. Ela responde "quem está de plantão na minha equipe, ou na organização inteira, esta semana?" sem abrir cada escala.

Os turnos da linha do tempo são os mesmos com que o OneUptime aciona as pessoas, substituições de usuário incluídas: a linha do tempo, as regras de escalonamento e os feeds de calendário leem todos do mesmo lugar.

```mermaid title="Um único conjunto de turnos por trás da linha do tempo, dos acionamentos e dos feeds de calendário"
flowchart TB
    subgraph setup["Cada escala"]
        direction LR
        layers["Camadas e rotações"]
        overrides["Substituições<br/>de usuário"]
    end
    layers --> shifts["Quem está de<br/>plantão, e quando"]
    overrides --> shifts
    shifts --> timeline["Linha do tempo<br/>de plantões"]
    shifts --> paging["As regras de<br/>escalonamento<br/>os acionam"]
    shifts --> feeds["Feeds de<br/>calendário"]
```

## Abra a linha do tempo

- **Plantão** > **Linha do tempo de plantões** mostra todas as escalas que você pode ver, agrupadas pela equipe proprietária. Em **Escalas de plantão**, **Linha do tempo de plantões** no menu **⋯** abre a mesma página.
- **Equipes** > uma equipe > **Escalas de plantão** mostra só as escalas de que essa equipe é proprietária.

Uma equipe é proprietária de uma escala quando aparece na página **Proprietários** da escala. As escalas sem equipe proprietária ficam agrupadas em **Sem equipe proprietária**. Desligue **Agrupar por equipe** para ver todas as escalas em uma única lista, ordenada por nome.

## Leia a grade

| Na grade | O que significa |
| --- | --- |
| Uma barra | Um turno: quem está de plantão, de quando até quando. Uma pessoa tem a mesma cor em todas as escalas. |
| Uma barra esmaecida | Um turno no passado. |
| Uma barra marcada com **⇄** | Uma substituição: alguém está cobrindo um turno. A faixa fina abaixo dela mostra a pessoa cujo turno está sendo coberto, riscada. |
| Uma barra fina com o nome de uma política | Várias políticas de plantão usam esta escala, e essa política tem uma substituição própria: ela aciona esta pessoa, enquanto as outras acionam quem está de plantão na linha. |
| Um bloco âmbar hachurado | Uma lacuna de cobertura: ninguém está de plantão. Um alerta que escala para essa escala não aciona ninguém. Uma escala que cobre só o horário ativo das camadas tem lacunas só dentro desse horário. Clique nele e escolha **Editar camadas da escala** para preencher a lacuna: uma substituição só muda quem tem um turno, e uma lacuna não tem nenhum. |
| A linha vermelha | Agora. |
| A linha abaixo do nome de uma escala | Quem está de plantão agora, ou **Ninguém de plantão agora**. Uma escala fora do [horário de plantão](/docs/on-call/schedules#horário-de-plantão) dela mostra **Fora do horário**. |

Passe o ponteiro sobre uma barra ou uma lacuna, ou chegue até elas pelo teclado, para ver os detalhes.

Abaixo da grade, **De plantão esta semana** (**De plantão este mês** na visualização mensal) lista todo mundo que está de plantão no período. Passe o ponteiro sobre um nome para ver por quanto tempo a pessoa está de plantão, e em quantas escalas.

## Mude o período e o fuso horário

- Alterne entre **Semana** e **Mês**, navegue com as setas e volte com **Hoje**.
- Os horários aparecem no seu próprio fuso horário. O botão de fuso horário abre **Ver a linha do tempo em um fuso horário**, que mostra a linha do tempo em qualquer outro fuso sem mudar quem está de plantão: cada escala continua passando o turno no próprio fuso horário.
- A linha do tempo cobre 180 dias para trás e 365 dias para frente.

> [!NOTE]
> Os turnos passados são recalculados a partir da configuração atual de cada escala, então mostram a rotação como está configurada agora, o que pode ser diferente de quem foi de fato acionado na época. Para as horas que as pessoas realmente passaram de plantão, use **Plantão** > **Relatórios** > **Tempo de plantão do usuário**. Veja [Tempo de plantão do usuário](/docs/on-call/readiness#tempo-de-plantão-do-usuário).

## Encontre uma escala ou uma pessoa

- **Pesquisar** encontra nomes de escalas, nomes de equipes e as pessoas de plantão.
- O filtro de equipe limita a visualização a uma equipe ou a **Minhas equipes**; **Escalas em que estou** mantém só as escalas de que você faz parte.
- Acima da grade, clique em **sem ninguém de plantão agora** ou **com lacunas de cobertura esta semana** (**com lacunas de cobertura este mês** na visualização mensal) para ver só essas escalas. Clique de novo para ver todos. Uma escala fora do horário não entra em nenhum dos dois.
- Clique em uma pessoa abaixo da grade, ou em uma das barras dela, para destacar todos os turnos dela. **Limpar destaque** desfaz isso, e **Limpar filtros** limpa a pesquisa e os filtros.

## Quem vê o quê

| Vale para | Regra |
| --- | --- |
| Permissões | As mesmas permissões e restrições por rótulo de **Escalas de plantão**, mais a permissão de ler as camadas das escalas. |
| Substituições | De quem é o turno que uma substituição cobre só aparece para quem pode ler substituições de usuário. A barra fina de uma política também exige permissão para ler essa política. Os demais continuam vendo quem está de plantão. |
| Número de escalas | Até 250 escalas por vez, ordenadas por nome. A página **Escalas de plantão** de uma equipe limita a lista às escalas dessa equipe. |
| Plano | No OneUptime Cloud, a linha do tempo precisa do plano **Growth**, como as escalas de plantão. |

## Próximos passos

:::cards
- [Escalas de plantão](/docs/on-call/schedules): Defina quem se reveza, as camadas e os horários de plantão.
- [Feeds de calendário](/docs/on-call/calendar-feeds): Leve seus turnos para o Google Agenda, o Outlook ou o Calendário da Apple.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Decida quem cada nível de uma política de plantão aciona.
:::
