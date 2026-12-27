# Disco do ClickHouse

O ClickHouse guarda toda a telemetria de um servidor: os logs, as métricas, os traces, as exceções e os perfis. Quando um dos discos dele enche, o ClickHouse para de salvar telemetria. O OneUptime verifica cada disco do ClickHouse a cada cinco minutos, e avisa os administradores mestres antes que um deles encha.

:::cards
- [Como você é avisado](#como-você-é-avisado): Um e-mail, depois uma notificação de interrupção.
- [Quando ele enche](#quando-ele-enche): A previsão, e os últimos 30 dias de cada disco.
- [Mudar ou desativar a notificação](#mudar-ou-desativar-a-notificação): Um interruptor na página ClickHouse.
- [Dar mais espaço ao ClickHouse](#dar-mais-espaço-ao-clickhouse): Um disco maior, ou menos telemetria.
- [Limpeza automática](#limpeza-automática): Excluir a telemetria mais antiga para abrir espaço.
- [Definir pela sua configuração](#definir-pela-sua-configuração): Values do Helm ou `config.env`, para um servidor novo.
- [Quando o ClickHouse recusa telemetria](#quando-o-clickhouse-recusa-telemetria): Tabelas somente leitura, e o Keeper.
- [Telemetria além da retenção](#telemetria-além-da-retenção): O que o ClickHouse deveria ter excluído, e como liberar esse espaço.
:::

## Como você é avisado

Conta o disco mais cheio: num cluster, é o disco mais cheio de qualquer shard ou réplica. Conta também um disco com previsão de encher em até 14 dias, por mais cheio que esteja: veja [Quando ele enche](#quando-ele-enche).

| Disco usado | O que acontece |
| --- | --- |
| 80%, o limite de notificação | **Integridade do OneUptime > Capacidade** mostra **Disco do ClickHouse** como perto do limite, com a configuração que lhe dá mais espaço. Cada administrador mestre recebe um e-mail. |
| Previsão de encher em até 14 dias | O mesmo que no limite. O e-mail diz quando o disco enche. |
| Previsão de encher em até 3 dias | Cada administrador mestre recebe o segundo e-mail, marcado como crítico. |
| 90% | Cada administrador mestre recebe o segundo e-mail, marcado como crítico, e uma notificação de interrupção por push e SMS, pelos canais escolhidos em **Integridade do OneUptime > Notificações de interrupção** no Admin Dashboard. |
| 5 pontos abaixo do limite (75%) | Saudável de novo. Na próxima vez que o disco encher, você é avisado de novo. |
| Abaixo de 85% depois de uma notificação de interrupção | Uma notificação de interrupção diz que o disco tem espaço de novo. |

Cada e-mail é enviado uma vez. A notificação de interrupção que diz que o disco tem espaço de novo é enviada em até 5 minutos, e qualquer outra no máximo uma vez por hora.

Isso vale para todo servidor, novo ou atualizado. Um servidor atualizado a partir de uma versão que tinha isso desativado passa a tê-lo ativado: veja [Atualização](/docs/installation/upgrading#outras-mudanças-na-18).

## Quando ele enche

O OneUptime prevê quando cada disco do ClickHouse vai encher a partir do que o ClickHouse já sabe: quanto um dia de telemetria ocupa no disco, nos últimos sete dias completos, e por quanto tempo um dia dela fica até que a retenção o exclua. Então um disco que ainda está enchendo até o que a retenção dele mantém não é dado como prestes a encher: a telemetria mantida por 15 dias para de fazer o disco crescer assim que o primeiro dia dela é excluído. A previsão cobre só a telemetria. O que mais cresce no disco, como o PostgreSQL, as imagens e os backups no Docker Compose, conta em quão cheio o disco está, e portanto nos e-mails a 80% e 90%.

- **Integridade do OneUptime > Capacidade** e **Integridade do OneUptime > ClickHouse** mostram os últimos 30 dias de cada disco, e dizem quando ele enche, como "A 40 GB por dia, ele enche em cerca de 5 dias", ou onde a telemetria dele para de crescer, como "A telemetria para de crescer ao atingir sua retenção. O disco fica então com cerca de 480 GB de 500 GB em uso, se nada mais crescer nele".
- **Integridade do OneUptime > Capacidade**, em **Plano de capacidade**, diz se o disco tem espaço para uma vez e meia o tamanho em que os dados dele se estabilizam, e qual tamanho teria esse espaço: com o `helm upgrade` que o define, no Kubernetes, ou como o tamanho até o qual aumentar o disco do servidor, no Docker Compose.
- Um disco com previsão de encher em até 14 dias está perto do limite, por mais cheio que esteja: cada administrador mestre recebe o e-mail, que diz quando ele enche, e a Integridade do OneUptime mostra uma descoberta **Disco do ClickHouse** com o dia. Com até 3 dias, eles recebem o segundo e-mail, marcado como crítico, e a descoberta passa a ser algo a corrigir. A notificação de interrupção por push e SMS continua sendo enviada com 90% de uso.
- Um servidor novo diz que ainda não há histórico suficiente: a previsão precisa de três dias de telemetria no disco.
- Onde as partes do ClickHouse não podem ser lidas, como num nó que não responde, a previsão lê as próprias amostras do disco: a mediana das variações de um dia para o outro nas últimas duas semanas.
- Uma tabela que guarda telemetria que o ClickHouse deveria ter excluído tem a previsão de manter toda ela, já que a retenção dela não está sendo aplicada: veja [Telemetria além da retenção](#telemetria-além-da-retenção).

O OneUptime guarda uma amostra de cada disco, e de cada outro limite da página Capacidade, uma vez por hora, por 400 dias. Os Workers excluem as mais antigas.

Para dar mais espaço a um disco que enche, no Kubernetes aumente `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` com o operador da Altinity) e execute `helm upgrade`. No Docker Compose, aumente o disco do servidor em que ele roda. Ou guarde menos telemetria: veja [Dar mais espaço ao ClickHouse](#dar-mais-espaço-ao-clickhouse).

## Mudar ou desativar a notificação

:::steps
### Abra a página ClickHouse
No Admin Dashboard, abra **Integridade do OneUptime**, depois **ClickHouse**.

### Edite a política de capacidade
Selecione **Editar política de capacidade**. Desative **Avisar com capacidade alta**, ou mude **Limite de notificação (%)**, depois salve.
:::

- Desativado, nenhum e-mail e nenhuma notificação de interrupção são enviados sobre o disco do ClickHouse. **Integridade do OneUptime > Capacidade** continua mostrando quão cheio ele está.
- Com um limite acima de 90%, o segundo e-mail e a notificação de interrupção são enviados no limite.

## Dar mais espaço ao ClickHouse

| Instalação | O que fazer |
| --- | --- |
| Kubernetes (Helm) | Aumente `clickhouse.persistence.size`, ou `clickhouseOperator.altinity.persistence.size` com o operador da Altinity, e execute `helm upgrade`. O chart aumenta o volume no lugar quando a storage class dele permite. |
| Docker Compose | Aumente o disco do servidor em que o Docker Compose roda. O ClickHouse guarda os dados no volume `clickhouse`, nesse disco. |
| Qualquer uma | Guarde menos telemetria: diminua a retenção dela em **Configurações do projeto > Telemetria e APM > Retenção de dados**. Veja [Retenção de dados](/docs/telemetry/data-retention). |

## Limpeza automática

A limpeza automática fica desativada, a menos que você a ative, na página ClickHouse.

Quando está ativada, o OneUptime exclui permanentemente as partições de telemetria mais antigas em todo o cluster assim que um disco chega ao gatilho de limpeza (90%, a menos que mudado), até que todos os discos voltem à meta de limpeza (80%, a menos que mudada). A telemetria excluída não pode ser recuperada, a menos que você tenha um backup.

Cada execução fica em **Integridade do OneUptime > Log de integridade**, com quanto do espaço usado no disco mais cheio era telemetria. Quando a maior parte era outra coisa, como no Docker Compose, onde o PostgreSQL, as imagens e os backups ficam no mesmo disco, a limpeza pode nunca chegar à meta: [coloque os dados do OneUptime num disco próprio](/docs/installation/docker-compose#colocar-os-dados-do-oneuptime-num-disco-próprio), ou remova as imagens de versões anteriores com `npm run cleanup`.

## Definir pela sua configuração

Um servidor instalado pelo Helm ou pelo Docker Compose pode iniciar com essas configurações já feitas. Defina-as nos values `clickhouseCapacity` do chart do Helm, ou no `config.env` para o Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Value do Helm | `config.env` | O que aceita |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` ou `false`. Ativado, a menos que `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | Uma porcentagem inteira de 1 a 100. 80, a menos que definido |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` ou `false`. Desativado, a menos que `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | Uma porcentagem inteira de 1 a 100. 90, a menos que definido |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | Uma porcentagem inteira de 1 a 100, menor que o gatilho. 80, a menos que definido |

- Elas são lidas uma única vez, quando o servidor é novo. A partir daí, a página ClickHouse guarda as configurações e mostra as que estão em vigor.
- Um valor mudado na configuração depois não é aplicado. Mude-o na página.
- Cada valor é verificado como a página o verifica. Um que seria recusado, como uma meta acima do gatilho, fica de fora, e o log do servidor diz por quê. Os outros ainda são definidos.
- Deixe um valor vazio para manter o padrão do OneUptime.

## Quando o ClickHouse recusa telemetria

Toda tabela do ClickHouse em que o OneUptime guarda telemetria é replicada, e o ClickHouse Keeper a coordena, também num único servidor. Ali, o Keeper roda dentro do ClickHouse e guarda o log dele no disco do ClickHouse, então um disco cheio pode parar o Keeper. Uma tabela cuja sessão do Keeper se perde passa a ser somente leitura, e o ClickHouse recusa todas as inserções nela enquanto ainda responde. A visão geral da Integridade do OneUptime, e o `npm run doctor`, dizem isso:

| Descoberta | O que significa |
| --- | --- |
| **Inserções recusadas pelo ClickHouse** | Nos últimos 10 minutos o ClickHouse recusou telemetria, e diz por quê: `NOT_ENOUGH_SPACE` (um disco cheio), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` ou `NO_ZOOKEEPER` (o Keeper), `AUTHENTICATION_FAILED` (ele não aceita mais a senha do ClickHouse do OneUptime). Diz também se o OneUptime guarda essa telemetria, para salvá-la assim que o ClickHouse a aceitar, ou se ela não foi salva. |
| **Tabelas do ClickHouse somente leitura** | As tabelas que o ClickHouse mantém somente leitura, pelo nome. |
| **ClickHouse Keeper** | O ClickHouse não consegue alcançar o Keeper. |
| **Inserções distribuídas do ClickHouse** | A telemetria que o ClickHouse guarda para os shards dele e não conseguiu repassar, com a tabela. |

Execute as instruções abaixo no `clickhouse-client`, e leia no log do ClickHouse o erro, na sua instalação:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Use o nome da sua release no lugar de `my-oneuptime`. Com o operador da Altinity, `kubectl get pods` lista os pods do ClickHouse e do Keeper dele.
:::

Para trazer de volta as tabelas somente leitura:

:::steps
### Dê espaço ao ClickHouse
Se um disco estiver cheio, [dê mais espaço ao ClickHouse](#dar-mais-espaço-ao-clickhouse) primeiro.

### Verifique o Keeper
Num único servidor, o Keeper é o próprio ClickHouse: leia no log do ClickHouse o erro do Keeper. Com o operador da Altinity, verifique os pods `<release>-clickhouse-keeper`.

### Reinicie as tabelas somente leitura
No `clickhouse-client`, liste-as, depois reinicie cada uma:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Se o ClickHouse disser que os metadados de uma tabela no Keeper se perderam, execute `SYSTEM RESTORE REPLICA` nela em vez disso.
:::

Para a telemetria guardada para os shards, leia por que ela não pôde ser repassada:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Corrija o que `last_exception` indica, como um shard fora do ar, uma tabela somente leitura ou um disco cheio. O ClickHouse então envia os arquivos sozinho; `SYSTEM FLUSH DISTRIBUTED` na tabela os envia na hora.

## Telemetria além da retenção

O ClickHouse exclui a telemetria além da retenção nas mesclagens em segundo plano dele: as linhas de um dia de uma mesma retenção vão juntas, na primeira meia-noite depois do fim da retenção delas. As mesclagens não conseguem rodar num disco quase cheio, e uma mutação que falhou pode segurá-las. Então a telemetria fica, e o disco enche mais rápido do que as configurações de retenção permitem.

A Integridade do OneUptime diz isso quando o ClickHouse ainda guarda telemetria que deveria ter excluído há pelo menos dois dias, com as tabelas, as partições delas e o tamanho. **Integridade do OneUptime > ClickHouse** mostra quanto dos discos do ClickHouse ela ocupa, contando a cópia de cada réplica, como **Além da retenção**.

- Uma partição só conta quando toda ela está além da retenção, em todos os nós. Um dia que ainda guarda telemetria dentro da retenção, em qualquer shard, não conta.
- Ela é lida das partes do ClickHouse, em todos os nós. Enquanto um nó não responde, **Além da retenção** mostra um traço: não dá para saber.

Execute as instruções abaixo no `clickhouse-client`, na sua instalação:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Use o nome da sua release no lugar de `my-oneuptime`. Com o operador da Altinity, `kubectl get pods` lista os pods do ClickHouse e do Keeper dele.
:::

Para liberar esse espaço:

:::steps
### Deixe o ClickHouse mesclar
Se um disco estiver quase cheio, [dê mais espaço ao ClickHouse](#dar-mais-espaço-ao-clickhouse). Depois, no `clickhouse-client`, procure uma mutação que falhou, e corrija-a ou encerre-a:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Aplique a retenção
Faça o ClickHouse aplicar a retenção a cada partição que a Integridade do OneUptime indica, da mais antiga para a mais nova. Ela mostra o comando para a mais antiga, com o seu banco de dados e o seu cluster, como:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Ele exclui só as linhas além da retenção. Acompanhe-o em `system.mutations` até terminar:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Ou remova a partição
Para liberar o espaço na hora, remova a partição em vez disso, em todos os nós. `max_partition_size_to_drop = 0` suspende a proteção do ClickHouse contra remover uma partição de mais de 50 GB, só para esta instrução:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Próximos passos

:::cards
- [Dimensionamento e planejamento de capacidade](/docs/installation/sizing): De quanto disco o ClickHouse precisa.
- [Retenção de dados](/docs/telemetry/data-retention): Por quanto tempo a telemetria é mantida.
:::
