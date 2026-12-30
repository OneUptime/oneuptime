# Orçamentos de erros

O orçamento de erros é a indisponibilidade que a meta de um SLO permite. Uma meta de 99,9% não significa "nunca cair": significa "você pode ficar fora do ar até 43 minutos em 30 dias, então gaste esse tempo com sabedoria". Esta página explica como o OneUptime conta o orçamento, quanto ele dura, como ele volta e quem fica sabendo.

:::cards
- [Como o orçamento é calculado](#como-o-orçamento-é-calculado): A fórmula e o orçamento das metas mais comuns.
- [Autonomia do orçamento](#autonomia-do-orçamento): Quanto o orçamento dura no ritmo atual.
- [Como o orçamento se recupera](#como-o-orçamento-se-recupera): Janelas móveis e meses do calendário.
- [Notificações aos proprietários](#notificações-aos-proprietários): Quem fica sabendo quando o orçamento está acabando.
:::

## Como o orçamento é calculado

O orçamento total é a parte da janela que sua meta não promete:

```text
total budget = (100% − target) × window length
```

| Meta | Janela de 7 dias | Janela de 28 dias | Janela de 30 dias | Janela de 90 dias |
| --- | --- | --- | --- | --- |
| 99% | 1 h 40 min 48 s | 6 h 43 min 12 s | 7 h 12 min | 21 h 36 min |
| 99,5% | 50 min 24 s | 3 h 21 min 36 s | 3 h 36 min | 10 h 48 min |
| 99,9% | 10 min 5 s | 40 min 19 s | 43 min 12 s | 2 h 9 min 36 s |
| 99,95% | 5 min 2 s | 20 min 10 s | 21 min 36 s | 1 h 4 min 48 s |
| 99,99% | 1 min 0 s | 4 min 2 s | 4 min 19 s | 12 min 58 s |

A página **Configurações** do SLO mostra o orçamento que a meta permite ao lado da meta, por exemplo "43 min 12 s de inatividade por janela de 30 dias".

### O orçamento de um SLO com vários monitores

No modo **Qualquer monitor fora do ar**, o orçamento é `(100% − target) × window`, não importa quantos monitores o SLO mede: a janela é uma única linha do tempo.

No modo **Média de segundos dos monitores**, o orçamento é contado em segundos-monitor, somados entre os monitores, então cresce com o número de monitores: um SLO de três monitores com 99,9% em 30 dias tem cerca de 129 minutos de orçamento em vez de 43. As porcentagens (SLI, orçamento restante, taxa de consumo) significam a mesma coisa; só as durações mudam.

### O orçamento de um mês do calendário

Um SLO de mês do calendário tem o orçamento do mês inteiro desde o primeiro dia: um SLO de 99,9% em um mês de 31 dias tem todos os seus 44 min 38 s no dia 1. O orçamento não é proporcional à parte do mês que já passou, então uma queda de um minuto na manhã do dia 1 gasta um minuto do orçamento do mês.

### O orçamento do horário de serviço

Um SLO com [horário de serviço](/docs/slo/introduction#horário-de-serviço) tem somente o orçamento do seu horário de serviço: `(100% − target) × service hours in the window`. Trinta dias contêm cerca de 170 horas de serviço de segunda a sexta-feira, das 09:00 às 17:00, então uma meta de 99,9% permite nelas cerca de 10 minutos de indisponibilidade, não 43. A indisponibilidade fora delas não gasta nada. Quantas horas uma janela contém muda com seus fins de semana e feriados, por isso as **Configurações** dão o orçamento como uma parte: "0,1% do horário de serviço".

## Orçamento restante

À medida que a indisponibilidade se acumula, a **Visão geral** mostra o orçamento restante no bloco **Orçamento de erros restante**:

- como porcentagem do total, que também decide o status do SLO e preenche a barra. A barra tem uma marca no limite de risco do SLO;
- como duração, por exemplo "Restam 31 min 4 s de 43 min 12 s".

Quando o orçamento acaba, o bloco mostra **Sem orçamento**. Quando a indisponibilidade o ultrapassa, o bloco mostra **Orçamento excedido** e o excesso como tempo, por exemplo "4 dias 23 min acima do orçamento · 5 min 47 s permitido": o SLO usou todos os 5 minutos e 47 segundos do orçamento, e mais 4 dias e 23 minutos. A barra fica vazia e vermelha.

O orçamento restante é guardado como número com sinal para cálculos e gráficos de histórico, então ali um orçamento ultrapassado aparece como porcentagem negativa. Uma porcentagem muito negativa significa que o excesso é grande em relação ao orçamento; não é a parcela do tempo em que o serviço ficou fora do ar.

Quais segundos contam como indisponibilidade é decidido pelos status de indisponibilidade do SLO e, para um SLO de vários monitores, pelo modo de vários monitores, ambos em **Configurações** → **Cálculo de inatividade**. Veja [Visão geral dos SLOs](/docs/slo/introduction).

## Autonomia do orçamento

O bloco **Autonomia do orçamento** da **Visão geral** responde a "se continuar assim, quando acaba o orçamento?". Ele divide o orçamento restante pela taxa de consumo dos últimos 60 minutos:

```text
runway = budget left ÷ (burn rate × (100% − target))
```

| O bloco mostra | O que significa |
| --- | --- |
| Uma duração, como **~2 dias 5 h** | No ritmo atual, o orçamento acaba em mais ou menos esse tempo. Em âmbar, e em vermelho quando falta um dia ou menos. **Menos de 1 min** significa menos de um minuto. |
| **Sem consumo** | Nenhum orçamento foi gasto nos últimos 60 minutos. |
| **Sustentável** | Só janelas móveis: a autonomia é de pelo menos uma janela inteira, então o orçamento não é gasto mais rápido do que a indisponibilidade antiga sai da janela. Nesse ritmo, ele não acaba. |
| **Dura até a redefinição** | Só meses do calendário: o orçamento é zerado no início do próximo mês antes de acabar. |
| **Excedido** | O orçamento já foi gasto. O bloco diz quanto foi ultrapassado. |

Para SLOs de mês do calendário, o bloco também diz quando o orçamento é zerado.

A autonomia é uma projeção em linha reta. Em uma janela móvel, a indisponibilidade antiga que sai da janela devolve orçamento, o que a projeção ignora: leia-a como o tempo mínimo que você tem. Ela não é mostrada antes da primeira avaliação, nem para SLOs no modo **Média de segundos dos monitores**, cujo orçamento é contado em segundos-monitor e não em tempo real. Para um SLO com [horário de serviço](/docs/slo/introduction#horário-de-serviço), ela é contada em horas de serviço: 16 horas são dois dias das 09:00 às 17:00.

## Consumo do orçamento de erros

O gráfico **Burn-down do orçamento de erros** da **Visão geral** traça o orçamento restante, em porcentagem, ao longo da janela de conformidade atual:

- Uma linha em 0% marca onde o orçamento acaba, e uma linha tracejada marca o limite de risco do SLO.
- Quando o SLO tem uma política de orçamento de erros, uma linha com rótulo também marca o limite de cada nível: veja [Política de orçamento de erros](/docs/slo/error-budget-policy).
- Para SLOs de mês do calendário, uma linha suave desce de forma constante de um orçamento cheio no início do mês até um vazio no reinício. Abaixo dessa linha, o mês está gastando o orçamento rápido demais.
- Um ponto é registrado a cada avaliação, a cada 5 minutos, então o gráfico de um SLO novo fica vazio até a primeira avaliação.
- Arraste no gráfico para ampliar uma parte da janela. Clique duas vezes, ou clique em **Redefinir zoom**, para voltar a ver a janela inteira.

**Abrir métricas** abre a página **Métricas** do SLO, cuja aba **Histórico do orçamento de erros** vai até 400 dias para trás. Veja [Métricas e painéis de SLO](/docs/slo/metrics).

## Como o orçamento se recupera

Como o orçamento volta depende do tipo de janela do SLO:

:::tabs
@tab Rolling
Uma janela móvel sempre olha para trás a mesma distância a partir de agora, então a indisponibilidade acaba saindo dela: uma queda deixa de contar exatamente uma janela depois de acontecer. Uma queda de 30 minutos em 1º de junho sai das contas de um SLO de 30 dias em 1º de julho, e o orçamento volta aos poucos, à medida que cada segundo de indisponibilidade sai da janela, não tudo de uma vez.

Então a recuperação é conquistada, não agendada. Se pequenas quedas continuam acontecendo, a indisponibilidade antiga sai enquanto a nova entra, e o orçamento fica parado em vez de se recuperar.
@tab Calendar Month
Um SLO de mês do calendário é zerado à meia-noite do primeiro dia de cada mês, no fuso horário dele. O orçamento inteiro volta de uma vez e o mês anterior é encerrado. Nada passa de um mês para o outro, em nenhuma direção: um mês ruim não prejudica o seguinte, e um mês ótimo não dá folga a ele.
:::

### SLOs novos

Um SLO de janela móvel mais novo que a própria janela é medido com os dados que existem até agora, e o orçamento total cresce com eles: um SLO de 30 dias criado há uma semana tem, por enquanto, um orçamento de 7 dias. Até a janela ficar cheia, a **Visão geral** mostra o quanto ela está preenchida, com um indicador **Janela 23% preenchida** e a mesma nota no bloco **Orçamento de erros restante**. Espere que os números se estabilizem à medida que a janela se enche.

## Mudanças de status e o limite de risco

O orçamento restante decide o status do SLO:

| Status | Quando |
| --- | --- |
| **Íntegro** | Resta mais orçamento do que o limite de risco. |
| **Em risco** | O orçamento restante está no limite de risco ou abaixo dele: 20% por padrão. |
| **Orçamento esgotado** | O orçamento restante está em zero ou abaixo. |

Defina o limite de risco em **Configurações** → **Objetivo**.

Janelas móveis se recuperam um segundo de cada vez, então um SLO perto de um limite poderia ficar indo e voltando entre dois status. Para que cada mudança de status tenha significado, um SLO só sai de um status quando passou claramente do limite:

```mermaid title="Como o status acompanha o orçamento restante"
stateDiagram-v2
    state "Íntegro" as Healthy
    state "At Risk" as AtRisk
    state "Budget Exhausted" as Exhausted
    Healthy --> AtRisk: no limite ou abaixo
    AtRisk --> Healthy: 5 pontos acima do limite
    AtRisk --> Exhausted: em 0% ou abaixo
    Healthy --> Exhausted: em 0% ou abaixo
    Exhausted --> AtRisk: 2% do orçamento de volta
```

Com o limite padrão de 20%, um SLO em risco volta a íntegro com 25% de orçamento restante, e um SLO com orçamento esgotado volta a em risco com 2%. Cada mudança de status aparece no **Feed** do SLO, com o SLI, o orçamento e a taxa de consumo que a explicam.

Um status diz quanto orçamento resta, não o que sua equipe faz a respeito. Para deixar isso escrito para cada nível de orçamento restante, por exemplo no limite de risco ou quando o orçamento se esgota, dê ao SLO uma [política de orçamento de erros](/docs/slo/error-budget-policy).

## Notificações aos proprietários

Quando um SLO passa para **Em risco** ou **Orçamento esgotado**, o OneUptime avisa os proprietários dele:

- Os proprietários são os usuários e os membros das equipes na página **Proprietários** do SLO que ainda são membros do projeto. Um SLO sem proprietários avisa os Proprietários do projeto no lugar deles.
- Cada proprietário recebe um e-mail por padrão, e a notificação em qualquer outro canal que ele ativar para **Status do SLO alterado** em **Configurações do usuário** → **Configurações de notificação** → **Monitoramento**.
- O assunto do e-mail traz o status e o SLO, por exemplo `[SLO At Risk] API Availability`.

Para que um SLO perto de um limite não fique avisando sem parar, os proprietários recebem no máximo uma notificação por hora. Uma passagem para **Orçamento esgotado** é sempre enviada, mesmo dentro dessa hora.

> [!TIP]
> As notificações aos proprietários avisam os responsáveis por um SLO que o orçamento dele está em apuros. Para acionar sua equipe de plantão pelas políticas de escalonamento, use [Alertas e incidentes de taxa de consumo](/docs/slo/burn-rate-alerts). Uma regra de taxa de consumo também pode adicionar os proprietários do SLO a cada alerta e incidente que cria.

## Próximos passos

:::cards
- [Alertas e incidentes de taxa de consumo](/docs/slo/burn-rate-alerts): Avise sua equipe quando o orçamento é consumido rápido demais.
- [Política de orçamento de erros](/docs/slo/error-budget-policy): Deixe escrito o que a equipe faz à medida que o orçamento acaba.
- [Métricas e painéis de SLO](/docs/slo/metrics): Coloque o orçamento em gráficos ao longo do tempo.
- [Visão geral dos SLOs](/docs/slo/introduction): Metas, janelas e status de indisponibilidade.
:::
