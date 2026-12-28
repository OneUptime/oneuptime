# Disco de ClickHouse

ClickHouse guarda toda la telemetría de un servidor: sus registros, métricas, trazas, excepciones y perfiles. Cuando uno de sus discos se llena, ClickHouse deja de guardar telemetría. OneUptime comprueba cada disco de ClickHouse cada cinco minutos, y avisa a los administradores maestros antes de que uno se llene.

:::cards
- [Qué se te avisa](#qué-se-te-avisa): Un correo, y después un aviso de caída.
- [Cuándo se llena](#cuándo-se-llena): La previsión, y los últimos 30 días de cada disco.
- [Cambiar o desactivar la notificación](#cambiar-o-desactivar-la-notificación): Un interruptor en la página ClickHouse.
- [Dar más espacio a ClickHouse](#dar-más-espacio-a-clickhouse): Un disco más grande, o menos telemetría.
- [Depuración automática](#depuración-automática): Eliminar la telemetría más antigua para hacer sitio.
- [Definirlos desde tu configuración](#definirlos-desde-tu-configuración): Valores de Helm o `config.env`, para un servidor nuevo.
- [Cuando ClickHouse rechaza la telemetría](#cuando-clickhouse-rechaza-la-telemetría): Tablas de solo lectura, y Keeper.
- [Telemetría fuera de su retención](#telemetría-fuera-de-su-retención): Lo que ClickHouse debería haber eliminado, y cómo liberarlo.
:::

## Qué se te avisa

Cuenta el disco más lleno: en un clúster, es el disco más lleno de cualquier shard o réplica. También cuenta un disco que, según la previsión, se llenará en menos de 14 días, sea cual sea su ocupación: consulta [Cuándo se llena](#cuándo-se-llena).

| Disco usado | Qué ocurre |
| --- | --- |
| 80 %, el umbral de notificación | **Estado de OneUptime > Capacidad** muestra **Disco de ClickHouse** cerca de su límite, con el ajuste que le da más espacio. Cada administrador maestro recibe un correo. |
| Previsión de llenarse en menos de 14 días | Lo mismo que en el umbral. El correo dice cuándo se llena el disco. |
| Previsión de llenarse en menos de 3 días | Cada administrador maestro recibe el segundo correo, marcado como crítico. |
| 90 % | Cada administrador maestro recibe el segundo correo, marcado como crítico, y un aviso de caída por push y SMS, a través de los canales elegidos en **Estado de OneUptime > Avisos de caídas** en el Admin Dashboard. |
| 5 puntos por debajo del umbral (75 %) | Vuelve a estar sano. La próxima vez que el disco se llene, se te vuelve a avisar. |
| Por debajo del 85 % después de un aviso de caída | Un aviso de caída dice que el disco vuelve a tener espacio. |

Cada correo se envía una sola vez. El aviso de caída que dice que el disco vuelve a tener espacio se envía en menos de 5 minutos, y cualquier otro como mucho una vez por hora.

Esto está activado en todos los servidores, nuevos o actualizados. Un servidor actualizado desde una versión que lo tenía desactivado lo activa: consulta [Actualización](/docs/installation/upgrading#otros-cambios-en-la-18).

## Cuándo se llena

OneUptime prevé cuándo se llenará cada disco de ClickHouse a partir de lo que ClickHouse ya sabe: lo que ocupa en el disco un día de telemetría, en los últimos siete días completos, y cuánto tiempo se queda un día de ella antes de que su retención lo elimine. Así, de un disco que aún se está llenando hasta lo que conserva su retención no se dice que vaya a llenarse: la telemetría que se conserva 15 días deja de hacer crecer el disco en cuanto se elimina su primer día. La previsión abarca solo la telemetría. Lo demás que crece en el disco, como PostgreSQL, las imágenes y las copias de seguridad con Docker Compose, cuenta en lo lleno que está, y por tanto en los correos al 80 % y al 90 %.

- **Estado de OneUptime > Capacidad** y **Estado de OneUptime > ClickHouse** muestran los últimos 30 días de cada disco, y dicen cuándo se llenará, como «A 40 GB al día, se llenará en unos 5 días», o dónde deja de crecer su telemetría, como «La telemetría deja de crecer al llegar a su retención. El disco tiene entonces ocupados unos 480 GB de 500 GB, si nada más crece en él».
- **Estado de OneUptime > Capacidad**, en **Plan de capacidad**, dice si el disco tiene espacio para una vez y media lo que ocupan sus datos al estabilizarse, y el tamaño que lo tiene: con el `helm upgrade` que lo define en Kubernetes, o como el tamaño al que ampliar el disco del servidor en Docker Compose.
- Un disco que, según la previsión, se llenará en menos de 14 días está cerca de su límite, sea cual sea su ocupación: cada administrador maestro recibe el correo, que dice cuándo se llena, y Estado de OneUptime muestra un hallazgo **Disco de ClickHouse** con el día. En menos de 3 días, reciben el segundo correo, marcado como crítico, y el hallazgo pasa a ser uno que hay que corregir. El aviso de caída por push y SMS se sigue enviando al 90 % de uso.
- Un servidor nuevo dice que aún no hay historial suficiente: la previsión necesita tres días de telemetría en el disco.
- Donde no se pueden leer las partes de ClickHouse, como en un nodo que no responde, la previsión lee en su lugar las propias muestras del disco: la mediana de sus cambios de un día al siguiente en las dos últimas semanas.
- De una tabla que contiene telemetría que ClickHouse debería haber eliminado se prevé que la conserve toda, ya que su retención no se está aplicando: consulta [Telemetría fuera de su retención](#telemetría-fuera-de-su-retención).

OneUptime guarda una muestra de cada disco, y de cada uno de los demás límites de la página Capacidad, una vez por hora, durante 400 días. Los Workers eliminan las más antiguas.

Para dar más espacio a un disco que se llena, en Kubernetes aumenta `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` con el operador de Altinity) y ejecuta `helm upgrade`. En Docker Compose, amplía el disco del servidor en el que se ejecuta. O conserva menos telemetría: consulta [Dar más espacio a ClickHouse](#dar-más-espacio-a-clickhouse).

## Cambiar o desactivar la notificación

:::steps
### Abrir la página ClickHouse
En el Admin Dashboard, abre **Estado de OneUptime** y después **ClickHouse**.

### Editar la política de capacidad
Selecciona **Editar la política de capacidad**. Desactiva **Avisar con capacidad alta**, o cambia **Umbral de notificación (%)**, y después guarda.
:::

- Desactivada, no se envía ningún correo ni ningún aviso de caída sobre el disco de ClickHouse. **Estado de OneUptime > Capacidad** sigue mostrando lo lleno que está.
- Con un umbral por encima del 90 %, el segundo correo y el aviso de caída se envían al llegar al umbral.

## Dar más espacio a ClickHouse

| Instalación | Qué hacer |
| --- | --- |
| Kubernetes (Helm) | Aumenta `clickhouse.persistence.size`, o `clickhouseOperator.altinity.persistence.size` con el operador de Altinity, y ejecuta `helm upgrade`. El chart amplía el volumen en su sitio cuando su clase de almacenamiento lo permite. |
| Docker Compose | Amplía el disco del servidor en el que se ejecuta Docker Compose. ClickHouse guarda sus datos en el volumen `clickhouse`, en ese disco. |
| Cualquiera | Conserva menos telemetría: reduce su retención en **Ajustes del proyecto > Telemetría y APM > Retención de datos**. Consulta [Retención de datos](/docs/telemetry/data-retention). |

## Depuración automática

La depuración automática está desactivada a menos que la actives, en la página ClickHouse.

Cuando está activada, OneUptime elimina de forma permanente las particiones de telemetría más antiguas de todo el clúster en cuanto un disco alcanza el disparador de depuración (90 % salvo que lo cambies), hasta que todos los discos vuelven al objetivo de depuración (80 % salvo que lo cambies). La telemetría eliminada no se puede recuperar a menos que tengas una copia de seguridad.

Cada ejecución está en **Estado de OneUptime > Registro de estado**, con cuánto del espacio usado en el disco más lleno era telemetría. Cuando la mayor parte era otra cosa, como con Docker Compose, donde PostgreSQL, las imágenes y las copias de seguridad están en el mismo disco, puede que la depuración nunca llegue a su objetivo: [pon los datos de OneUptime en su propio disco](/docs/installation/docker-compose#poner-los-datos-de-oneuptime-en-su-propio-disco), o elimina las imágenes de versiones anteriores con `npm run cleanup`.

## Definirlos desde tu configuración

Un servidor instalado con Helm o Docker Compose puede arrancar con estos ajustes ya hechos. Defínelos en los valores `clickhouseCapacity` del chart de Helm, o en `config.env` para Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Valor de Helm | `config.env` | Qué admite |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` o `false`. Activado salvo que sea `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | Un porcentaje entero de 1 a 100. 80 si no se define |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` o `false`. Desactivado salvo que sea `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | Un porcentaje entero de 1 a 100. 90 si no se define |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | Un porcentaje entero de 1 a 100, menor que el disparador. 80 si no se define |

- Se leen una vez, cuando el servidor es nuevo. A partir de entonces, la página ClickHouse guarda los ajustes y muestra los que están en vigor.
- Un valor que se cambia más tarde en la configuración no se aplica. Cámbialo en la página.
- Cada valor se comprueba como lo comprueba la página. Uno que se rechazaría, como un objetivo por encima del disparador, se omite, y el registro del servidor dice por qué. Los demás se definen igualmente.
- Deja un valor vacío para conservar el valor predeterminado de OneUptime.

## Cuando ClickHouse rechaza la telemetría

Todas las tablas de ClickHouse en las que OneUptime guarda telemetría están replicadas, y ClickHouse Keeper las coordina, también en un único servidor. Allí, Keeper se ejecuta dentro de ClickHouse y guarda su registro en el disco de ClickHouse, así que un disco lleno puede detener Keeper. Una tabla cuya sesión de Keeper se pierde pasa a ser de solo lectura, y ClickHouse rechaza todas las inserciones en ella aunque siga respondiendo. La vista general de Estado de OneUptime, y `npm run doctor`, lo indican:

| Hallazgo | Qué significa |
| --- | --- |
| **ClickHouse rechazó inserciones** | En los últimos 10 minutos, ClickHouse rechazó telemetría, y dice por qué: `NOT_ENOUGH_SPACE` (un disco lleno), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` o `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (ya no acepta la contraseña de ClickHouse de OneUptime). También dice si OneUptime conserva esa telemetría, para guardarla en cuanto ClickHouse la acepte, o si no se guardó. |
| **Tablas de ClickHouse de solo lectura** | Las tablas que ClickHouse mantiene en solo lectura, por su nombre. |
| **Keeper de ClickHouse** | ClickHouse no puede llegar a Keeper. |
| **Inserciones distribuidas de ClickHouse** | La telemetría que ClickHouse retiene para sus shards y no pudo reenviar, con la tabla. |

Ejecuta las sentencias de abajo en `clickhouse-client`, y busca el error en el registro de ClickHouse, en tu instalación:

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

Usa el nombre de tu release en lugar de `my-oneuptime`. Con el operador de Altinity, `kubectl get pods` lista sus pods de ClickHouse y de Keeper.
:::

Para recuperar las tablas de solo lectura:

:::steps
### Dar espacio a ClickHouse
Si un disco está lleno, primero [da más espacio a ClickHouse](#dar-más-espacio-a-clickhouse).

### Comprobar Keeper
En un único servidor, Keeper es el propio ClickHouse: busca el error de Keeper en el registro de ClickHouse. Con el operador de Altinity, comprueba los pods `<release>-clickhouse-keeper`.

### Reiniciar las tablas de solo lectura
En `clickhouse-client`, lístalas y después reinicia cada una:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Si ClickHouse dice que los metadatos de una tabla en Keeper se han perdido, ejecuta en su lugar `SYSTEM RESTORE REPLICA` sobre ella.
:::

Para la telemetría retenida para los shards, consulta por qué no se pudo reenviar:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Corrige lo que nombra `last_exception`, como un shard caído, una tabla de solo lectura o un disco lleno. Después, ClickHouse envía los archivos por sí solo; `SYSTEM FLUSH DISTRIBUTED` sobre la tabla los envía de inmediato.

## Telemetría fuera de su retención

ClickHouse elimina la telemetría fuera de su retención en sus fusiones en segundo plano: las filas de un día con una misma retención se eliminan juntas, en la primera medianoche después de que termine su retención. Las fusiones no pueden ejecutarse en un disco casi lleno, y una mutación fallida puede retenerlas. Entonces la telemetría se queda, y el disco se llena más rápido de lo que permiten los ajustes de retención.

Estado de OneUptime lo indica cuando ClickHouse todavía conserva telemetría que debería haber eliminado hace al menos dos días, con las tablas, sus particiones y el tamaño. **Estado de OneUptime > ClickHouse** muestra cuánto ocupa de los discos de ClickHouse, contando la copia de cada réplica, como **Fuera de retención**.

- Una partición solo cuenta cuando toda ella está fuera de su retención, en todos los nodos. Un día que aún contiene telemetría dentro de su retención, en cualquier shard, no cuenta.
- Se lee de las partes de ClickHouse, en todos los nodos. Mientras un nodo no responde, **Fuera de retención** muestra un guion: no se puede saber.

Ejecuta las sentencias de abajo en `clickhouse-client`, en tu instalación:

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

Usa el nombre de tu release en lugar de `my-oneuptime`. Con el operador de Altinity, `kubectl get pods` lista sus pods de ClickHouse y de Keeper.
:::

Para liberar ese espacio:

:::steps
### Dejar que ClickHouse fusione
Si un disco está casi lleno, [da más espacio a ClickHouse](#dar-más-espacio-a-clickhouse). Después, en `clickhouse-client`, busca una mutación que haya fallado, y corrígela o cancélala:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Aplicar la retención
Haz que ClickHouse aplique la retención a cada partición que nombra Estado de OneUptime, empezando por la más antigua. Muestra el comando para la más antigua, con tu base de datos y tu clúster, como:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Solo elimina las filas fuera de su retención. Síguelo en `system.mutations` hasta que termine:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### O eliminar la partición
Para liberar el espacio de inmediato, elimina en su lugar la partición, en todos los nodos. `max_partition_size_to_drop = 0` levanta la protección de ClickHouse contra la eliminación de una partición de más de 50 GB, solo para esta sentencia:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Próximos pasos

:::cards
- [Dimensionamiento y planificación de capacidad](/docs/installation/sizing): Cuánto disco necesita ClickHouse.
- [Retención de datos](/docs/telemetry/data-retention): Cuánto tiempo se conserva la telemetría.
:::
