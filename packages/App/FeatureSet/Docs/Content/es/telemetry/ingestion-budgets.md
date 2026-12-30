# Presupuestos de ingesta

Un presupuesto de ingesta limita cuánta telemetría envía un proyecto en un día, para que un servicio ruidoso o un bucle de registros descontrolado no pueda llenar su almacenamiento. El administrador de la instancia fija un presupuesto diario para cada señal, para todos los proyectos o para uno solo, y cualquiera que pueda editar una clave de ingesta puede dar a la clave un presupuesto propio más pequeño. Cada presupuesto puede tener además un límite de frecuencia por segundo.

:::cards
- [Cómo funcionan los presupuestos](#cómo-funcionan-los-presupuestos): Tres niveles, contados a medida que llega la telemetría.
- [Fijar los presupuestos predeterminados de todos los proyectos](#fijar-los-presupuestos-predeterminados-de-todos-los-proyectos): En los ajustes del Admin Dashboard.
- [Dar a una clave de ingesta su propio presupuesto](#dar-a-una-clave-de-ingesta-su-propio-presupuesto): Una parte del presupuesto del proyecto.
- [Dar a un equipo o a una etiqueta su propio presupuesto](#dar-a-un-equipo-o-a-una-etiqueta-su-propio-presupuesto): Para los servicios, hosts y otros recursos del equipo o con la etiqueta.
- [Alertar sobre un presupuesto](#alertar-sobre-un-presupuesto): Antes de que se agote, y cuando se agota.
:::

## Cómo funcionan los presupuestos

La telemetría se descuenta a medida que llega: del presupuesto de su proyecto para su señal, y del de su clave de ingesta cuando la clave tiene uno. Cuando un presupuesto diario se agota, esa señal se rechaza hasta que el presupuesto se restablece.

```mermaid title="Qué comprueba OneUptime antes de almacenar telemetría"
flowchart TB
    request["Llega telemetría con<br/>una clave de ingesta"] --> budget{"¿Presupuesto de hoy<br/>agotado?"}
    budget -->|"Sí"| refused["Rechazada con 403<br/>hasta el<br/>restablecimiento"]
    budget -->|"No"| rate{"¿Supera el límite<br/>de frecuencia?"}
    rate -->|"Sí"| throttled["Rechazada con 429:<br/>el emisor reintenta"]
    rate -->|"No"| counted["Contada y luego<br/>almacenada"]
```

- **Tres niveles.** El predeterminado de la instancia se aplica a todos los proyectos. El administrador de la instancia puede dar a un proyecto un presupuesto propio en su lugar, o ningún límite. El presupuesto de una clave solo subdivide el de su proyecto: puede ser menor, nunca mayor.
- **Cinco señales.** Los registros, las trazas, las métricas, los perfiles y los eventos de seguridad tienen cada uno su propio presupuesto. Las reproducciones de sesiones tienen sus propios límites: consulte [Reproducción de sesiones](/docs/telemetry/session-replay).
- **Presupuesto total combinado opcional.** Un administrador de instancia puede establecer un presupuesto diario y un límite de tasa para todas las señales juntas en **Presupuesto total predeterminado** o **Presupuesto total para este proyecto** (mostrado como la fila **Todas las señales** y publicado bajo `signal` `total`).
- **División por señal para administradores de proyecto.** Los Propietarios del proyecto y los Administradores del proyecto pueden limitar señales individuales dentro del presupuesto diario del proyecto en **Presupuestos por señal** en la página de uso, para que una señal ruidosa no consuma todo el presupuesto.
- **Los bytes se cuentan tal como se almacenan.** Un presupuesto cuenta las filas en las que se almacena la telemetría, antes de que ClickHouse las comprima, igual que [Uso de telemetría](/docs/telemetry/usage) y la facturación. En una solicitud, los atributos de un servicio o de un host aparecen una sola vez para todos sus registros; una vez almacenados, cada fila los repite. Así que una solicitud puede contar muchas veces su propio tamaño, y comprimirla no cambia nada. Hasta que se almacenan sus filas, cuenta su propio tamaño, descomprimida. Un GB son 1024³ bytes, y un MB, 1024² bytes.
- **Lo que no se almacena no cuenta.** Lo que quita un [filtro de descarte](/docs/telemetry/drop-filters-and-scrub-rules) vuelve a salir del presupuesto una vez procesada la solicitud. Un límite de frecuencia cuenta una solicitud cuando llega, se almacene lo que se almacene de ella.
- **La última solicitud se almacena entera.** Una solicitud que llega mientras un presupuesto aún tiene margen se almacena completa, así que un presupuesto agotado puede indicar algo más del 100 %.
- **Nada se limita hasta que se fija un presupuesto.** Toda instalación empieza sin presupuestos, y un proyecto sin presupuesto no se cuenta en absoluto.
- **Los cambios llegan a todos los servidores en un minuto.**
- **La telemetría se acepta cuando no se puede contar.** Los presupuestos se cuentan en Valkey. Mientras no se puede acceder a Valkey, OneUptime almacena la telemetría sin contarla en lugar de rechazarla, y las páginas de presupuestos lo indican.

## Antes de empezar

- **Para los presupuestos de la instancia y de un proyecto, el Admin Dashboard.** En una instalación autoalojada, solo el administrador de la instancia los fija. Los Propietarios del proyecto y los Administradores del proyecto ven los presupuestos de un proyecto, pero no pueden cambiarlos.
- **Para el presupuesto propio de una clave, un rol que edite claves de ingesta.** Propietario del proyecto o Administrador del proyecto, o un rol personalizado con el permiso Edit Ingestion Key.
- **Para el presupuesto de un equipo o de una etiqueta, Propietario del proyecto o Administrador del proyecto.**
- **Para ver los presupuestos, un rol que vea el uso del proyecto.** Los roles que ven la página [Uso de telemetría](/docs/telemetry/usage) ven en ella los presupuestos del proyecto.

## Fijar los presupuestos predeterminados de todos los proyectos

:::steps
### Abrir los presupuestos de ingesta

En el Admin Dashboard, vaya a **Ajustes → Servidor → Presupuestos de ingesta**. **Servidor** empieza contraído en el menú lateral: haga clic en él para abrirlo.

### Fijar los presupuestos diarios

En la tarjeta **Presupuestos diarios predeterminados**, haga clic en **Editar presupuestos diarios predeterminados**, escriba un número de GB para cada señal que quiera limitar, por ejemplo **Registros (GB por día)**, y haga clic en **Guardar cambios**. Deje una señal vacía para no tener límite.

Para elegir un número, mire un día de mucha actividad del proyecto en [Uso de telemetría](/docs/telemetry/usage), en el Admin Dashboard: cuenta los mismos bytes.

### Fijar los límites de frecuencia, si los necesita

En la tarjeta **Límites de frecuencia predeterminados**, haga clic en **Editar límites de frecuencia predeterminados** y escriba un número de MB por segundo para una señal, por ejemplo **Registros (MB por segundo)**. Un límite de frecuencia evita que una ráfaga agote en minutos el presupuesto de un día.
:::

La tarjeta **Advertencia y restablecimiento** contiene el umbral de advertencia y la hora a la que se restablece el día de presupuesto: consulte [La advertencia y el restablecimiento](#la-advertencia-y-el-restablecimiento).

## Fijar los presupuestos de un proyecto

:::steps
### Abrir el proyecto

En el Admin Dashboard, vaya a **Proyectos**, haga clic en el proyecto y luego en **Presupuestos de ingesta** en su menú lateral. La página se abre con lo que el proyecto ha usado hoy de sus presupuestos.

### Fijar sus presupuestos diarios

En la tarjeta **Presupuestos diarios de este proyecto**, haga clic en **Editar presupuestos diarios**. Escriba un número de GB en lugar del predeterminado de la instancia para una señal, o 0 para no tener ningún límite. Deje una señal vacía para mantener el predeterminado de la instancia.

### Fijar sus límites de frecuencia

En la tarjeta **Límites de frecuencia de este proyecto**, haga clic en **Editar límites de frecuencia** y fíjelos de la misma manera: un número de MB por segundo, 0 para no tener límite o vacío para el predeterminado de la instancia.
:::

Los miembros del proyecto ven estos presupuestos en su página [Uso de telemetría](/docs/telemetry/usage), en modo de solo lectura.

## Dar a una clave de ingesta su propio presupuesto

El presupuesto de una clave es una parte del de su proyecto: un emisor que inunda su propia clave se detiene en el presupuesto de la clave, mientras las demás claves del proyecto siguen enviando.

:::steps
### Abrir la clave

Vaya a **Ajustes del proyecto → Telemetría y APM → Claves de ingesta** y haga clic en la clave. **Telemetría y APM** empieza contraído en el menú lateral: haga clic en él para abrirlo.

### Fijar sus presupuestos

En la tarjeta **Presupuestos de ingesta**, haga clic en **Editar presupuestos de ingesta**. Escriba un número de GB por día para cada señal que quiera limitar en el paso **Presupuestos diarios**, y un número de MB por segundo en el paso **Límites de frecuencia**. Deje una señal vacía para que la clave no tenga presupuesto propio.

### Guardar los presupuestos

Haga clic en **Guardar cambios**. El presupuesto de una clave no puede superar el de su proyecto: OneUptime lo rechaza e indica el máximo posible.
:::

- **Cuentan los dos presupuestos.** La telemetría enviada con la clave se descuenta del presupuesto de la clave y del presupuesto del proyecto, y el que se agote primero la rechaza.
- **Un presupuesto de proyecto rebajado también limita a la clave.** Cuando el presupuesto del proyecto se rebaja por debajo del de una clave, la clave queda limitada al del proyecto.

## Dar a un equipo o a una etiqueta su propio presupuesto

El presupuesto de un equipo o de una etiqueta también es una parte del de su proyecto, para los servicios, hosts, clústeres y otros recursos de los que el equipo es propietario o que llevan la etiqueta: el servicio o el host desbocado de un equipo se detiene en el presupuesto de su equipo, mientras el resto del proyecto sigue enviando, incluso por el mismo collector y la misma clave de ingesta.

:::steps
### Abrir la página Uso

Vaya a **Ajustes del proyecto → Telemetría y APM → Uso**, y abra **Más ajustes** al final de la página.

### Agregar el presupuesto

En la tarjeta **Presupuestos de equipos y etiquetas**, haga clic en **Crear Presupuesto**. Elija el equipo o la etiqueta en **Equipo o etiqueta**, y escriba un número de GB por día en **Registros (GB por día)**. Las demás señales están en **Más campos**. Deje una señal vacía para que no tenga presupuesto propio.

### Guardar el presupuesto

Haga clic en **Crear Presupuesto**. El presupuesto de un equipo o de una etiqueta no puede superar el de su proyecto: OneUptime lo rechaza e indica el máximo posible.
:::

- **Qué cuenta.** Los registros, trazas, métricas y perfiles de cada servicio, host, clúster y otro recurso del que el equipo es propietario o que lleva la etiqueta, tanto si se envían por OpenTelemetry (OTLP) como, en el caso de los registros, desde Fluent Bit, Fluentd o syslog, incluido el syslog que los dispositivos de red envían a una sonda. Los eventos de seguridad solo cuentan en los presupuestos del proyecto y de la clave.
- **De quién es un recurso.** Un servicio, un host u otro recurso es de un equipo cuando el equipo está entre sus propietarios, y de una etiqueta cuando lleva la etiqueta: los mismos propietarios y etiquetas que deciden quién puede leer su telemetría. Un cambio en ellos cuenta en menos de un minuto.
- **Cuando se agota, la telemetría se descarta.** Su telemetría de esa señal se descarta hasta el restablecimiento, y al emisor no se le avisa: recibió su respuesta cuando llegó la telemetría. Lo que se descarta deja de contar en el presupuesto del proyecto o de la clave.
- **A quién se avisa.** Los Propietarios del proyecto reciben un correo cuando el presupuesto supera el umbral de advertencia, y cuando se agota.
- **Solo un presupuesto diario.** Un equipo o una etiqueta no tiene límite de frecuencia.
- **Cuenta cada presupuesto.** La telemetría de un servicio cuenta en los presupuestos de sus equipos y sus etiquetas, y en los de la clave y el proyecto, y el primero que se agota la detiene. Cuando el presupuesto del proyecto se rebaja por debajo del de un equipo o una etiqueta, queda limitado al del proyecto.

## Qué ven los emisores

| Cuándo | Por HTTP | Por OTLP/gRPC | Qué hace el emisor |
| --- | --- | --- | --- |
| Un presupuesto diario se agota | `403` | `RESOURCE_EXHAUSTED` | Descarta el lote: reintentar no sirve de nada antes del restablecimiento |
| Se supera un límite de frecuencia | `429` con `Retry-After` | `RESOURCE_EXHAUSTED` con un retraso para reintentar | Reintenta el lote tras el retraso |

Cada rechazo dice por qué. Por OTLP/HTTP, su cuerpo es un `google.rpc.Status`, en protobuf o JSON según cómo se envió la solicitud, así que el registro del emisor muestra un motivo como:

```text
This project's daily logs ingestion budget of 10 GB is used up, so OneUptime is not storing logs from this project until the budget resets at 2026-11-10 00:00 UTC.
```

- **Los demás emisores HTTP reciben JSON.** Fluent Bit, Fluentd, Syslog y los demás endpoints HTTP reciben `error`, `message` y `resetsAt`, y `retryAfterSeconds` cuando se trata de un límite de frecuencia.
- **A MQTT, a los flujos de la nube y a las sondas no se les puede avisar.** La telemetría que llega por MQTT o desde el flujo de un proveedor de nube se descarta cuando su presupuesto se agota, y también el syslog que los dispositivos de red envían a una sonda: los registros de cada dispositivo cuentan en el presupuesto de su propio proyecto. No se le aplica ningún límite de frecuencia: no se podría volver a enviar.
- **Tampoco a los servicios de un equipo o de una etiqueta.** Cuando el presupuesto de un equipo o de una etiqueta se agota, su telemetría se acepta y luego se descarta: consulte [Dar a un equipo o a una etiqueta su propio presupuesto](#dar-a-un-equipo-o-a-una-etiqueta-su-propio-presupuesto).
- **Los rechazos se cuentan.** Lo que un presupuesto agotado rechaza o descarta se cuenta como descartado, y cada solicitud que rechaza un límite de frecuencia, como limitada: consulte [Ver el uso y los descartes de hoy](#ver-el-uso-y-los-descartes-de-hoy).

## La advertencia y el restablecimiento

- **La advertencia.** Cuando un presupuesto diario supera el umbral de advertencia, el 80 % salvo que el administrador de la instancia lo cambie, los Propietarios del proyecto reciben un correo, y los exploradores muestran un banner encima de los datos de esa señal. Reciben un correo más cuando el presupuesto se agota. Cada presupuesto envía cada correo como máximo una vez al día.
- **El restablecimiento.** Cada día de presupuesto vuelve a empezar a las 00:00 UTC, salvo que el administrador de la instancia lo cambie. La tarjeta **Advertencia y restablecimiento** fija **Umbral de advertencia (%)**, de 1 a 99, **Hora de restablecimiento**, como HH:MM, y **Zona horaria de restablecimiento**: haga clic en **Editar advertencia y restablecimiento**.
- **Horario de verano.** El restablecimiento sigue el reloj de la zona horaria, así que el día de presupuesto en que cambia la hora dura una hora menos o una más. Una hora de restablecimiento que el cambio de hora se salta ocurre ese mismo tiempo después del salto.
- **Un restablecimiento cambiado empieza un día nuevo.** Cambiar la hora de restablecimiento o la zona horaria empieza al instante un nuevo día de presupuesto, sin nada contado todavía.

## Ver el uso y los descartes de hoy

Vaya a **Ajustes del proyecto → Telemetría y APM → Uso**. Mientras haya un presupuesto o un límite de frecuencia fijado para el proyecto, la página se abre con la tarjeta **Presupuestos de ingesta**, las claves con presupuesto propio están en la tarjeta **Presupuestos de las claves de ingesta**, y los equipos y etiquetas con presupuesto propio en la tarjeta **Presupuestos de equipos y etiquetas de hoy**:

| Columna | Qué muestra |
| --- | --- |
| **Señal** | La señal a la que corresponde la fila. |
| **Usado hoy** | Lo que se ha contado desde que empezó el día de presupuesto, y su parte del presupuesto. |
| **Presupuesto diario** | El presupuesto vigente, y dónde se fijó: **Predeterminado de la instancia**, **Fijado para este proyecto**, **Propio de esta clave**, **Propio de este equipo** o **Propio de esta etiqueta**. |
| **Límite de frecuencia** | El límite de frecuencia vigente. |
| **Descartado** | Lo que se rechazó o descartó porque el presupuesto estaba agotado. |
| **Limitado** | Cuántas solicitudes rechazó el límite de frecuencia. |
| **Estado** | **Dentro del presupuesto**, **Umbral de advertencia superado** o **Agotado**, **Sin presupuesto diario** para una señal que solo tiene límite de frecuencia, y **Desconocido** mientras no se pueden leer los recuentos. |

- **En la página de una clave**, la tarjeta **Uso del presupuesto de hoy** muestra lo que la clave ha usado de sus propios presupuestos.
- **En los exploradores**, un banner encima de los datos de registros, trazas, métricas, perfiles y eventos de seguridad indica cuándo el presupuesto de esa señal ha superado su umbral de advertencia o se ha agotado, o se ha agotado el de una clave, un equipo o una etiqueta, con **Ver presupuestos** para abrir la página Uso.
- **En el Admin Dashboard**, la página **Presupuestos de ingesta** de un proyecto muestra las mismas cifras.

## Alertar sobre un presupuesto

Cada 5 minutos, OneUptime escribe las cifras del día de cada presupuesto como métricas del proyecto, y un [monitor de métricas](/docs/monitor/metrics-monitor) alerta sobre ellas como sobre cualquier otra métrica:

| Métrica | Unidad | Qué contiene |
| --- | --- | --- |
| `oneuptime.telemetry.budget.used.bytes` | `By` | Los bytes descontados del presupuesto diario desde que empezó el día de presupuesto. |
| `oneuptime.telemetry.budget.used.percent` | `%` | Lo mismo, como porcentaje del presupuesto diario. A partir de 100, la señal se rechaza hasta el restablecimiento. |
| `oneuptime.telemetry.budget.dropped.bytes` | `By` | Los bytes rechazados o descartados desde que empezó el día de presupuesto porque el presupuesto estaba agotado. |
| `oneuptime.telemetry.budget.throttled.requests` | `{request}` | Las solicitudes que el límite de frecuencia rechazó desde que empezó el día de presupuesto. |

Cada punto lleva estos atributos:

| Atributo | Valor |
| --- | --- |
| `projectId` | El ID del proyecto. |
| `signal` | `logs`, `traces`, `metrics`, `profiles` o `security-events`. |
| `scope` | `project`, `ingestion-key` para el presupuesto propio de una clave, o `team` o `label` para el de un equipo o una etiqueta. |
| `ingestionKeyId` | El ID de la clave, para el presupuesto propio de una clave. |
| `ingestionKeyName` | El nombre de la clave cuando se escribió el punto, para el presupuesto propio de una clave. |
| `teamId` | El ID del equipo, para el presupuesto de un equipo. |
| `teamName` | El nombre del equipo cuando se escribió el punto, para el presupuesto de un equipo. |
| `labelId` | El ID de la etiqueta, para el presupuesto de una etiqueta. |
| `labelName` | El nombre de la etiqueta cuando se escribió el punto, para el presupuesto de una etiqueta. |

Para recibir un aviso al 90 % del presupuesto de registros del proyecto, cree un monitor de métricas sobre `oneuptime.telemetry.budget.used.percent`, filtrado por `signal` `logs` y `scope` `project`, que alerte cuando el máximo supere 90:

- **Agregue con el máximo.** Cada cifra solo crece durante un día de presupuesto.
- **Use una ventana de 15 minutos o más.** Se escribe un punto cada 5 minutos, y una ventana sin ningún punto resuelve la alerta.
- **Espere huecos, no ceros.** No se escribe nada para una cifra que vale 0, ni mientras no se pueden leer los recuentos.
- **No cuestan nada.** Estas métricas no se descuentan de ningún presupuesto ni cuentan como uso de telemetría, y se conservan tanto como las métricas de monitores: 30 días, salvo que el administrador de la instancia lo cambie. Los nombres de métrica que empiezan por `oneuptime.telemetry.budget.` están reservados para ellas: las métricas que sus aplicaciones envían con un nombre así se descartan.

## Solución de problemas

:::details Un collector registra 403 en sus exportaciones
El presupuesto diario del proyecto o de la clave para esa señal está agotado, y el collector descarta lo que no puede enviar hasta que el presupuesto se restablezca. Consulte **Usado hoy** en la página Uso. Pida al administrador de la instancia que aumente el presupuesto del proyecto, envíe menos o añada un filtro de descarte para que los registros que sobran no se guarden.
:::

:::details La telemetría de un equipo dejó de llegar, y ningún emisor registra un error
El presupuesto diario del equipo, o de una etiqueta de sus servicios, está agotado para esa señal, y su telemetría se descarta hasta que el presupuesto se restablezca. Consulte **Usado hoy** en la tarjeta **Presupuestos de equipos y etiquetas de hoy** de la página Uso, y aumente el presupuesto en **Más ajustes**.
:::

:::details Un collector registra 429 y reintenta
Envía más rápido de lo que permite un límite de frecuencia. Reintenta tras el retraso de `Retry-After`, así que no se pierde nada salvo que su cola se llene. Aumente el límite de frecuencia, o reparta los envíos de forma más uniforme.
:::

:::details «Usado hoy» es mayor que lo que muestra la página Uso de telemetría
Los dos cuentan los mismos bytes, pero no el mismo día. Un presupuesto cuenta el día de hoy, desde la hora a la que se reinicia su día. La página Uso cuenta un día una vez que ha terminado en UTC, al día siguiente. Una solicitud cuyas filas aún no se han almacenado cuenta su propio tamaño.
:::

:::details Los presupuestos dicen que no se pudieron leer los recuentos de hoy
OneUptime no puede acceder a Valkey, donde se cuentan los presupuestos. Hasta que pueda, la telemetría se almacena sin contarse, y no se aplica ningún presupuesto.
:::

## Próximos pasos

:::cards
- [Uso de telemetría](/docs/telemetry/usage): Vea lo que envía cada proyecto y cada servicio.
- [Filtros de descarte y reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules): Deje de almacenar la telemetría que no necesita.
- [Claves de ingesta](/docs/telemetry/ingestion-keys): Una clave para cada emisor, para que cada uno pueda tener un presupuesto.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alerte sobre las métricas de los presupuestos.
:::
