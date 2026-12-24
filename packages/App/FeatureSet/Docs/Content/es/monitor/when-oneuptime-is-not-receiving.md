# Cuando OneUptime no recibe datos

Mientras OneUptime se reinicia, se actualiza o procesa un atraso, nada de lo que envían sus agentes, colectores, sondas y emisores de heartbeat puede llegar a sus monitores. OneUptime registra cuándo ocurre eso y nunca cuenta ese tiempo en contra de un servidor, un host ni ningún otro recurso: ese tiempo no se monitoreó, así que no es tiempo de inactividad.

## Cómo funciona

Cada proceso de OneUptime que recibe datos registra cada 30 segundos que está recibiendo, siempre que pueda llegar a las bases de datos donde guarda los datos. OneUptime deja fuera tres tipos de tiempo:

- Sin recepción: ningún proceso registró nada durante más de 90 segundos. OneUptime estaba detenido, reiniciándose o actualizándose, o no podía llegar a una de sus bases de datos.
- Reconexión: los primeros 2 minutos después de que OneUptime vuelve a recibir, mientras los agentes se reconectan y envían lo que guardaron.
- Puesta al día: mientras la cola de datos pendientes de procesar lleva más de un minuto de atraso, el tiempo desde los datos más antiguos que aún esperan en ella. Para los monitores que leen telemetría, los datos pendientes de guardar cuentan del mismo modo, sea cual sea el servidor en el que esperan.

```mermaid title="El tiempo que OneUptime deja fuera"
flowchart TB
    receiving["Recibiendo"] -->|"sin registro durante 90 segundos"| down["Sin recepción"]
    down -->|"un proceso vuelve a registrar"| grace["Reconexión durante 2 minutos"]
    grace --> again["Recibiendo"]
```

Algunos tardan más de esos 2 minutos en volver a informar, así que OneUptime los espera antes de darlos por callados:

- Un agente de infraestructura de una versión anterior a 18.8.0 puede hacer una pausa de 5 minutos antes de volver a intentarlo. Su servidor se da por fuera de línea, como muy pronto, 6 minutos después de que OneUptime vuelve a recibir. Lo mismo vale para una sonda de una de esas versiones que se inició durante la interrupción.
- Un trabajo cron, o cualquier otra cosa que envía según un horario, no envía nada dos veces. Lo que envió durante la interrupción se pierde, y lo siguiente llega cuando toca. Los monitores de solicitudes entrantes y de correos entrantes lo esperan otro tanto del tiempo que llevaba sin llegar nada cuando OneUptime volvió, pero no más que los minutos de sus criterios, y una hora como máximo.

A lo que ya llevaba demasiado tiempo callado antes de la interrupción no se le espera.

Un reinicio que dura menos de 90 segundos no es una interrupción: los colectores vuelven a enviar lo que no pudieron entregar.

## Qué cambia durante ese tiempo

| Dónde | Qué hace OneUptime |
| --- | --- |
| Monitores de servidor / VM | El filtro **En línea** solo cuenta los minutos en que OneUptime estaba recibiendo: de forma predeterminada, un servidor está fuera de línea tras 3 minutos de silencio que OneUptime podría haber oído. |
| Monitores de solicitudes entrantes y de correos entrantes | **Recibido en minutos** y **No recibido en minutos** solo cuentan los minutos en que OneUptime estaba recibiendo. Cuando se cumple uno de esos criterios, su motivo indica cuántos de esos minutos se dejaron fuera. |
| Monitores de host, Kubernetes, Docker, métricas, registros, trazas y los demás monitores que leen telemetría | Una comprobación cuya ventana contiene tiempo sin recepción espera hasta que ese tiempo salga de la ventana, y nunca más de 15 minutos después de que terminó. Hasta entonces no cambia nada: ningún cambio de estado, y no se abre ni se resuelve ningún incidente ni alerta. Mientras OneUptime lleva atraso, una comprobación lee hasta los datos más antiguos que aún esperan en lugar de hasta ahora. |
| Filtros con **Evaluar estos criterios durante un periodo de tiempo** | Cuando los resultados de comprobaciones anteriores llevan más de un minuto esperando a guardarse, un filtro así no se evalúa: no abre ni resuelve nada. Los filtros sobre la última comprobación se evalúan como siempre. |
| Hosts, clústeres y el resto del inventario | Un recurso pasa a **Desconectado** solo después de que su umbral de silencio, 15 minutos para la mayoría, transcurra mientras OneUptime estaba recibiendo. |
| Sondas y agentes de IA | Pasan a **Desconectado** tras 3 minutos de silencio mientras OneUptime estaba recibiendo. |
| Gráficos de **Disponibilidad** de hosts, hosts de Docker y Podman y clústeres de Kubernetes | Ese tiempo se sombrea como **No monitoreado**, y la línea se corta ahí en lugar de caer a caído. La insignia de tiempo de actividad deja fuera ese tiempo; un intervalo con datos sigue contando como activo. |
| Tiempo de actividad de las páginas de estado y SLO | Ambos se calculan a partir de los estados de los monitores: sin un cambio de estado falso, no hay tiempo de inactividad falso. |

> [!NOTE]
> Dejar tiempo fuera no es rellenarlo. Un recurso nunca se muestra como activo durante un tiempo en que OneUptime no podía oírlo: ese tiempo simplemente no se juzga. En cuanto OneUptime vuelve a recibir, un recurso que de verdad está caído se juzga desde ese momento por lo que envía, o deja de enviar.

## Instalaciones autoalojadas

### Al arrancar

Mientras un proceso de OneUptime arranca, responde a toda solicitud, salvo a sus comprobaciones de estado, con `503 Service Unavailable` y `Retry-After: 5`, y un navegador recibe una página que se recarga sola. Los colectores y SDK de OpenTelemetry vuelven a enviar una solicitud así en lugar de descartar los datos. `/status/ready` falla hasta que el proceso está listo, de modo que Kubernetes no le envía tráfico antes.

### Réplicas worker

Un proceso solo registra que OneUptime está recibiendo cuando el tráfico entrante puede llegar a él. Si ejecuta réplicas que solo procesan colas, sin un ingress delante, establezca `RECEIVES_INGRESS_TRAFFIC` en `false` en ellas. De lo contrario, siguen registrando mientras todas las réplicas que reciben tráfico están caídas, y esa interrupción vuelve a contar en contra de sus recursos. El chart de Helm ya lo establece en sus pods worker, y un único contenedor de OneUptime no necesita nada.

```yaml title="Contenedor worker"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Qué se registra

OneUptime empieza a llevar este registro cuando actualiza a una versión que lo incluye; el tiempo anterior se juzga como siempre. Mientras ningún proceso registra que está recibiendo, el tiempo desde el último registro se trata como una interrupción durante una hora como máximo; después, el silencio vuelve a contar, así que un registro que dejó de escribirse no puede ocultar por mucho tiempo una caída de sus recursos. Cuando OneUptime arranca tras una ausencia más larga, la hora empieza con el arranque, así que sus primeras comprobaciones no dan nada por fuera de línea por el tiempo en que él mismo no estuvo. Los registros se conservan 400 días. Mientras OneUptime no puede leerlos, no da nada por silencioso ni por fuera de línea, y el log del servidor dice por qué.

Los datos que esperan tienen un límite parecido. La cola cuenta mientras OneUptime trabaja en ella. La telemetría pendiente de guardar cuenta durante una hora, y durante una hora más en cuanto ClickHouse vuelve a aceptarla. Después, los monitores juzgan sin lo que aún espera, así que una cola o una base de datos atascada no puede silenciarlos por mucho tiempo, y el log del servidor dice cuándo dejan de esperar la telemetría.

OneUptime también registra la telemetría que aceptó y después perdió porque ClickHouse la rechazó hasta que OneUptime desistió. Ese tiempo se deja fuera como el resto. Las versiones anteriores a 18.8.0 guardaban en Valkey la telemetría aceptada y los trabajos en cola, así que sus registros también pueden decir que la telemetría esperó allí demasiado, que Valkey perdió lo que tenía, con las colas que tenían trabajos en ese momento, o que no se pudieron leer las reglas de depuración de un proyecto. Estado de OneUptime, en el Admin Dashboard, muestra ambos registros de la última semana, cada vez con cuándo empezó y terminó, cuánto duró y por qué. Su lista de lo que requiere atención, `npm run doctor` y `diagnose.sh` nombran cada uno durante un día después, y el paquete de soporte guarda el último mes de ambos.

## Próximos pasos

:::cards
- [Monitor de hosts](/docs/monitor/host-monitor): Alertar sobre las métricas de un host.
- [Monitor de servidor / VM](/docs/monitor/server-monitor): Saber cuándo el agente de un servidor deja de informar.
- [Monitor de solicitudes entrantes](/docs/monitor/incoming-request-monitor): Convertir un heartbeat en un interruptor de hombre muerto.
- [Actualización](/docs/installation/upgrading): Actualizar una instalación autoalojada.
:::
